import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
	AssistantMessage,
	AssistantProgressMessage,
	ThinkingMessage,
	CommandOutputMessage,
	CommandResultMessage,
	BashToolUseMessage,
	CliRowMessage,
	ExternalToolUseMessage,
	McpToolUseMessage,
	PermissionRequestMessage,
	ToolResultMessage,
	TranscriptNoticeMessage,
	UnknownToolUseMessage,
	UserMessage,
	WaitToolUseMessage,
	type ChatMessage,
} from '$shared/chat-types';
import {
	announcementForAppendedRow,
	CHAT_FEED_ANNOUNCEMENT_BATCH_MS,
	ConversationFeedAnnouncementBatcher,
	ConversationFeedAnnouncerState,
	plainAnnouncementText,
} from '../conversation-feed-announcer';
import {
	EMPTY_CONVERSATION_FEED_MUTATION_REVISIONS,
	type ConversationFeedMutationClock,
	type ConversationFeedMutationKind,
} from '$lib/chat/transcript/conversation-feed-mutations';
import { responseMessageTypesAfter } from '$lib/chat/transcript/transcript-row-projection';
import { compileHiddenBashCommandPatterns } from '$lib/chat/transcript/hidden-bash-commands';

function clock(
	dataRevision: number,
	liveAppendRevision = 0,
	presentationRevision = 0,
	responseRevisions: Readonly<Record<string, number>> = liveAppendRevision > 0
		? { 'assistant-message': liveAppendRevision }
		: {},
): ConversationFeedMutationClock {
	return {
		dataRevision,
		lastResponseRevisionByMessageType: responseRevisions,
		lastRevisionByKind: {
			initial: 0,
			'live-append': liveAppendRevision,
			'history-earlier': 0,
			'history-later': 0,
			replacement: 0,
			'presentation-structure': presentationRevision,
		},
	};
}

function assistantRow(id: string, content: string) {
	return {
		kind: 'message' as const,
		id,
		seq: Number(id),
		message: new AssistantMessage('2026-01-01T00:00:00.000Z', content),
	};
}

function messageRow(id: string, message: ChatMessage) {
	return { kind: 'message' as const, id, seq: Number(id), message };
}

const enabled = {
	visible: true,
	pinnedToBottom: true,
	isLiveWindow: true,
	detachedStatus: 'New response available',
	hiddenToolTypes: [] as string[],
	hiddenBashCommands: null,
	floatingPermissionOccurrences: [] as string[],
};

describe('ConversationFeedAnnouncerState', () => {
	it('announces bounded command evidence without Markdown normalization', () => {
		const source = '  > file; printf "**literal**"\n';
		expect(announcementForAppendedRow(messageRow('1', new UserMessage('', source, undefined, { contentMode: 'literal' })), [])).toBe(source);
		expect(announcementForAppendedRow(messageRow('2', new CommandOutputMessage('', 'command-1', 'stderr', 'plain',
			source, { executorId: 'local', projectPath: '/workspace' })), [])).toBe(source);
		expect(announcementForAppendedRow(messageRow('3', new CommandResultMessage('', 'command-1', {
			outcome: 'finished', exitCode: 0, signal: null, capture: 'complete', cwd: { kind: 'reported', path: '/workspace' },
		})), [])).toBeNull();
	});

	it.each(['error', 'warning'] as const)('announces a durable %s once and keeps missing-result fallback', noticeType => {
		const initial = assistantRow('1', 'initial');
		const message = new CommandResultMessage('', 'command-1', {
			outcome: noticeType === 'error' ? 'failed' : 'finished',
			exitCode: noticeType === 'error' ? 127 : 0, signal: null,
			capture: noticeType === 'error' ? 'complete' : 'truncated', cwd: { kind: 'reported', path: '/workspace' },
		});
		const result = messageRow('2', message);
		const notice = { kind: 'local-notice' as const, id: 'notice', noticeType, content: message.content, timestamp: '' };
		const announcer = new ConversationFeedAnnouncerState();
		announcer.reconcile({ surfaceIdentity: 'chat', rows: [initial], mutationClock: clock(1), ...enabled });
		expect(announcer.reconcile({ surfaceIdentity: 'chat', rows: [initial, result], mutationClock: clock(2, 2), ...enabled })).toBe(message.content);
		expect(announcer.reconcile({ surfaceIdentity: 'chat', rows: [initial, result, notice], mutationClock: clock(3, 2, 3), ...enabled })).toBeNull();
		announcer.reconcile({ surfaceIdentity: 'other', rows: [initial], mutationClock: clock(1), ...enabled });
		expect(announcer.reconcile({ surfaceIdentity: 'other', rows: [initial, notice], mutationClock: clock(2, 0, 2), ...enabled })).toBe(plainAnnouncementText(message.content));
	});

	it('announces the error once when its durable notice has no announcement', () => {
		const initial = assistantRow('1', 'initial');
		const message = new TranscriptNoticeMessage('', 'Working directory save failed');
		const diagnostic = messageRow('2', message);
		const notice = { kind: 'local-notice' as const, id: 'notice', noticeType: 'error' as const, content: message.content, timestamp: '' };
		const announcer = new ConversationFeedAnnouncerState();
		announcer.reconcile({ surfaceIdentity: 'chat', rows: [initial], mutationClock: clock(1), ...enabled });
		expect(announcer.reconcile({ surfaceIdentity: 'chat', rows: [initial, diagnostic], mutationClock: clock(2, 2), ...enabled })).toBeNull();
		expect(announcer.reconcile({ surfaceIdentity: 'chat', rows: [initial, diagnostic, notice], mutationClock: clock(3, 2, 3), ...enabled })).toBe(message.content);
	});

	it('does not announce the initial or replacement transcript', () => {
		const announcer = new ConversationFeedAnnouncerState();
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [assistantRow('1', 'existing')],
				mutationClock: clock(1),
				...enabled,
			}),
		).toBe('');
	});

	it('announces only newly appended visible conversation text at the live end', () => {
		const announcer = new ConversationFeedAnnouncerState();
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: [assistantRow('1', 'existing')],
			mutationClock: clock(1),
			...enabled,
		});
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [assistantRow('1', 'existing'), assistantRow('2', 'new response')],
				mutationClock: clock(2, 2),
				...enabled,
			}),
		).toBe('new response');
	});

	it('acknowledges hidden and detached appends without replaying them later', () => {
		const announcer = new ConversationFeedAnnouncerState();
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: [assistantRow('1', 'existing')],
			mutationClock: clock(1),
			...enabled,
		});
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [assistantRow('1', 'existing'), assistantRow('2', 'while detached')],
				mutationClock: clock(2, 2),
				...enabled,
				visible: false,
				pinnedToBottom: false,
			}),
		).toBe('');
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [assistantRow('1', 'existing'), assistantRow('2', 'while detached')],
				mutationClock: clock(2, 2),
				...enabled,
			}),
		).toBeNull();
	});

	it('emits one concise status while visibly detached', () => {
		const announcer = new ConversationFeedAnnouncerState();
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: [assistantRow('1', 'existing')],
			mutationClock: clock(1),
			...enabled,
		});
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [assistantRow('1', 'existing'), assistantRow('2', 'first unseen response')],
				mutationClock: clock(2, 2),
				...enabled,
				pinnedToBottom: false,
			}),
		).toBe('New response available');
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [
					assistantRow('1', 'existing'),
					assistantRow('2', 'first unseen response'),
					assistantRow('3', 'second unseen response'),
				],
				mutationClock: clock(3, 3),
				...enabled,
				pinnedToBottom: false,
			}),
		).toBeNull();
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [
					assistantRow('1', 'existing'),
					assistantRow('2', 'first unseen response'),
					assistantRow('3', 'second unseen response'),
				],
				mutationClock: clock(3, 3),
				...enabled,
			}),
		).toBe('');
	});

	it('announces live responses and permissions while viewing an older window', () => {
		const announcer = new ConversationFeedAnnouncerState();
		const olderRows = [assistantRow('1', 'older response')];
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: olderRows,
			mutationClock: clock(1),
			...enabled,
			pinnedToBottom: false,
			isLiveWindow: false,
		});

		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: olderRows,
				mutationClock: clock(2, 2),
				...enabled,
				pinnedToBottom: false,
				isLiveWindow: false,
			}),
		).toBe('New response available');
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: olderRows,
				mutationClock: clock(3, 3),
				...enabled,
				pinnedToBottom: false,
				isLiveWindow: false,
			}),
		).toBeNull();

		const permissionAnnouncer = new ConversationFeedAnnouncerState();
		permissionAnnouncer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: olderRows,
			mutationClock: clock(1),
			...enabled,
			pinnedToBottom: false,
			isLiveWindow: false,
		});
		expect(
			permissionAnnouncer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: olderRows,
				mutationClock: clock(1),
				...enabled,
				pinnedToBottom: false,
				isLiveWindow: false,
				floatingPermissionOccurrences: ['incarnation-1'],
			}),
		).toBe('New response available');
	});

	it('filters historical response status through the visible tool contract', () => {
		const announcer = new ConversationFeedAnnouncerState();
		const olderRows = [assistantRow('1', 'older response')];
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: olderRows,
			mutationClock: clock(1),
			...enabled,
			pinnedToBottom: false,
			isLiveWindow: false,
		});

		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: olderRows,
				mutationClock: clock(2, 2, 0, { 'wait-tool-use': 2 }),
				...enabled,
				pinnedToBottom: false,
				isLiveWindow: false,
			}),
		).toBeNull();
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: olderRows,
				mutationClock: clock(3, 3, 0, { 'bash-tool-use': 3 }),
				...enabled,
				pinnedToBottom: false,
				isLiveWindow: false,
				hiddenToolTypes: ['bash-tool-use'],
			}),
		).toBeNull();
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: olderRows,
				mutationClock: clock(4, 4, 0, { 'bash-tool-use': 4 }),
				...enabled,
				pinnedToBottom: false,
				isLiveWindow: false,
			}),
		).toBe('New response available');
	});

	it('keeps detached response status type-based when command content is unavailable', () => {
		const announcer = new ConversationFeedAnnouncerState();
		const olderRows = [assistantRow('1', 'older response')];
		const hiddenBashCommands = compileHiddenBashCommandPatterns([
			{ pattern: 'git *', mode: 'glob' },
		]);
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: olderRows,
			mutationClock: clock(1),
			...enabled,
			pinnedToBottom: false,
			isLiveWindow: false,
			hiddenBashCommands,
		});

		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: olderRows,
				mutationClock: clock(2, 2, 0, { 'bash-tool-use': 2 }),
				...enabled,
				pinnedToBottom: false,
				isLiveWindow: false,
				hiddenBashCommands,
			}),
		).toBe('New response available');
	});

	it.each([
		'wait-tool-use',
		'unknown-tool-use',
		'external-tool-use',
		'mcp-tool-use',
		'thinking',
		'error',
	])('does not announce suppressed historical response type %s', (messageType) => {
		const announcer = new ConversationFeedAnnouncerState();
		const olderRows = [assistantRow('1', 'older response')];
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: olderRows,
			mutationClock: clock(1),
			...enabled,
			pinnedToBottom: false,
			isLiveWindow: false,
		});

		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: olderRows,
				mutationClock: clock(2, 2, 0, { [messageType]: 2 }),
				...enabled,
				pinnedToBottom: false,
				isLiveWindow: false,
			}),
		).toBeNull();
	});

	it('checks each historical response type against its own revision', () => {
		const announcer = new ConversationFeedAnnouncerState();
		const olderRows = [assistantRow('1', 'older response')];
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: olderRows,
			mutationClock: clock(2, 0, 0, { 'assistant-message': 1 }),
			...enabled,
			pinnedToBottom: false,
			isLiveWindow: false,
		});

		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: olderRows,
				mutationClock: clock(3, 3, 0, {
					'assistant-message': 1,
					'wait-tool-use': 3,
				}),
				...enabled,
				pinnedToBottom: false,
				isLiveWindow: false,
			}),
		).toBeNull();
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: olderRows,
				mutationClock: clock(4, 4, 0, {
					'assistant-message': 4,
					'wait-tool-use': 3,
				}),
				...enabled,
				pinnedToBottom: false,
				isLiveWindow: false,
			}),
		).toBe('New response available');
	});

	it('announces a historical batch containing suppressed and visible response types', () => {
		const announcer = new ConversationFeedAnnouncerState();
		const olderRows = [assistantRow('1', 'older response')];
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: olderRows,
			mutationClock: clock(1),
			...enabled,
			pinnedToBottom: false,
			isLiveWindow: false,
		});

		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: olderRows,
				mutationClock: clock(2, 2, 0, {
					'assistant-message': 2,
					'wait-tool-use': 2,
				}),
				...enabled,
				pinnedToBottom: false,
				isLiveWindow: false,
			}),
		).toBe('New response available');
	});

	it('allows a new detached status after returning from a historical window', () => {
		const announcer = new ConversationFeedAnnouncerState();
		const olderRows = [assistantRow('1', 'older response')];
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: olderRows,
			mutationClock: clock(1),
			...enabled,
			pinnedToBottom: false,
			isLiveWindow: false,
		});
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: olderRows,
				mutationClock: clock(2, 2),
				...enabled,
				pinnedToBottom: false,
				isLiveWindow: false,
			}),
		).toBe('New response available');

		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: olderRows,
				mutationClock: clock(2, 2),
				...enabled,
				pinnedToBottom: false,
			}),
		).toBe('');
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [...olderRows, assistantRow('2', 'new live response')],
				mutationClock: clock(3, 3),
				...enabled,
				pinnedToBottom: false,
			}),
		).toBe('New response available');
	});

	it('treats visible tool output as a detached response update', () => {
		const announcer = new ConversationFeedAnnouncerState();
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: [assistantRow('1', 'existing')],
			mutationClock: clock(1),
			...enabled,
		});
		const firstTool = messageRow('2', new BashToolUseMessage('', 'tool-1', 'pwd'));
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [assistantRow('1', 'existing'), firstTool],
				mutationClock: clock(2, 2),
				...enabled,
				pinnedToBottom: false,
			}),
		).toBe('New response available');
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [
					assistantRow('1', 'existing'),
					firstTool,
					messageRow('3', new BashToolUseMessage('', 'tool-2', 'ls')),
				],
				mutationClock: clock(3, 3),
				...enabled,
				pinnedToBottom: false,
			}),
		).toBeNull();
	});

	it('does not treat suppressed tool output as a detached response update', () => {
		const announcer = new ConversationFeedAnnouncerState();
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: [assistantRow('1', 'existing')],
			mutationClock: clock(1),
			...enabled,
		});
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [
					assistantRow('1', 'existing'),
					messageRow('2', new BashToolUseMessage('', 'tool-1', 'pwd')),
				],
				mutationClock: clock(2, 2),
				...enabled,
				pinnedToBottom: false,
				hiddenToolTypes: ['bash-tool-use'],
			}),
		).toBeNull();
	});

	it('does not announce or treat as a response bash output hidden by a command pattern', () => {
		const announcer = new ConversationFeedAnnouncerState();
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: [assistantRow('1', 'existing')],
			mutationClock: clock(1),
			...enabled,
		});
		const hiddenBashCommands = compileHiddenBashCommandPatterns([
			{ pattern: 'git *', mode: 'glob' },
		]);
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [
					assistantRow('1', 'existing'),
					messageRow('2', new BashToolUseMessage('', 'tool-1', 'git status')),
				],
				mutationClock: clock(2, 2),
				...enabled,
				pinnedToBottom: false,
				hiddenBashCommands,
			}),
		).toBeNull();
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [
					assistantRow('1', 'existing'),
					messageRow('2', new BashToolUseMessage('', 'tool-1', 'git status')),
				],
				mutationClock: clock(2, 2),
				...enabled,
				hiddenBashCommands,
			}),
		).toBeNull();
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [
					assistantRow('1', 'existing'),
					messageRow('2', new BashToolUseMessage('', 'tool-1', 'git status')),
					messageRow('3', new BashToolUseMessage('', 'tool-2', 'pwd')),
				],
				mutationClock: clock(3, 3),
				...enabled,
				hiddenBashCommands,
			}),
		).toBe('Bash');
	});

	it('announces only the newly streamed suffix at the live end', () => {
		const announcer = new ConversationFeedAnnouncerState();
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: [assistantRow('1', 'Hello')],
			mutationClock: clock(1),
			...enabled,
		});
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [assistantRow('1', 'Hello world')],
				mutationClock: clock(2, 2),
				...enabled,
			}),
		).toBe('world');
	});

	it('announces new rows before streamed revisions in the same update', () => {
		const announcer = new ConversationFeedAnnouncerState();
		const chat = { ...enabled, surfaceIdentity: 'chat:generation' };
		announcer.reconcile({ ...chat, rows: [assistantRow('1', 'first')], mutationClock: clock(1) });
		expect(announcer.reconcile({
			...chat,
			rows: [assistantRow('1', 'first continued'), assistantRow('2', 'second')],
			mutationClock: clock(2, 2),
		})).toBe('second\ncontinued');
	});

	it('flattens Markdown without exposing formatting punctuation', () => {
		expect(plainAnnouncementText('## See [the file](/tmp/file) and `value`')).toBe(
			'See the file and value',
		);
		expect(plainAnnouncementText('Before\n```ts\nconst value = 1;\n```\nafter')).toBe(
			'Before Code block after',
		);
	});

	it('announces user text, local notices, known tools, and permission requests', () => {
		expect(announcementForAppendedRow(messageRow('1', new UserMessage('', 'hello')), [])).toBe(
			'hello',
		);
		expect(
			announcementForAppendedRow(messageRow('4', new UserMessage(
				'',
				'consultation complete',
				undefined,
				undefined,
				{ origin: 'cli', style: 'info', title: 'Status' },
			)), []),
		).toBe('CLI info: Status. consultation complete');
		expect(
			announcementForAppendedRow(messageRow('5', new CliRowMessage(
				'',
				'**deployment complete**',
				{ style: 'notice' },
				'markdown',
				'Deploy',
			)), []),
		).toBe('CLI notice: Deploy. deployment complete');
		expect(
			announcementForAppendedRow(
				{
					kind: 'local-notice',
					id: 'notice',
					noticeType: 'info',
					content: '**updated**',
					timestamp: '',
				},
				[],
			),
		).toBe('updated');
		expect(
			announcementForAppendedRow(messageRow('2', new BashToolUseMessage('', 'tool-1', 'pwd')), []),
		).toBe('Bash');
		expect(
			announcementForAppendedRow(
				messageRow(
					'3',
					new PermissionRequestMessage(
						'',
						'incarnation-1',
						new BashToolUseMessage('', 'tool-2', 'rm file'),
					),
				),
				[],
			),
		).toBe('Permission required');
	});

	it('suppresses hidden, terminal, unknown, external, MCP, and nonvisual tools', () => {
		expect(
			announcementForAppendedRow(messageRow('1', new BashToolUseMessage('', 'tool-1', 'pwd')), [
				'bash-tool-use',
			]),
		).toBeNull();
		expect(
			announcementForAppendedRow(
				messageRow('2', new WaitToolUseMessage('', 'tool-2', 'execution-1')),
				[],
			),
		).toBeNull();
		expect(
			announcementForAppendedRow(
				messageRow('3', new UnknownToolUseMessage('', 'tool-3', 'secret_provider_name', {})),
				[],
			),
		).toBeNull();
		expect(
			announcementForAppendedRow(
				messageRow('4', new ExternalToolUseMessage('', 'tool-4', 'secret', {}, 'provider')),
				[],
			),
		).toBeNull();
		expect(
			announcementForAppendedRow(
				messageRow('5', new McpToolUseMessage('', 'tool-5', 'server', 'private_tool', {})),
				[],
			),
		).toBeNull();
		expect(
			announcementForAppendedRow(
				messageRow('6', new ToolResultMessage('', 'tool-1', {}, false)),
				[],
			),
		).toBeNull();
	});

	it('announces appended local notices and floating permissions without virtual mount events', () => {
		const announcer = new ConversationFeedAnnouncerState();
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: [assistantRow('1', 'existing')],
			mutationClock: clock(1),
			...enabled,
		});
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [
					assistantRow('1', 'existing'),
					{
						kind: 'local-notice',
						id: 'notice',
						noticeType: 'info',
						content: 'Working',
						timestamp: '',
					},
				],
				mutationClock: clock(2, 0, 2),
				...enabled,
			}),
		).toBe('Working');
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [
					assistantRow('1', 'existing'),
					{
						kind: 'local-notice',
						id: 'notice',
						noticeType: 'info',
						content: 'Working',
						timestamp: '',
					},
				],
				mutationClock: clock(2, 0, 2),
				...enabled,
				floatingPermissionOccurrences: ['incarnation-1'],
			}),
		).toBe('Permission required');
	});

	it('announces the newest row when a large live batch trims the previous tail', () => {
		const announcer = new ConversationFeedAnnouncerState();
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: [assistantRow('1', 'existing')],
			mutationClock: clock(1),
			...enabled,
		});
		const replacementWindow = Array.from({ length: 200 }, (_, index) =>
			assistantRow(String(index + 2), `response ${index + 2}`),
		);
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: replacementWindow,
				mutationClock: clock(2, 2),
				...enabled,
			}),
		).toBe('response 201');
	});

	it('does not repeat a pending user message when its durable echo replaces it', () => {
		const announcer = new ConversationFeedAnnouncerState();
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: [assistantRow('1', 'existing')],
			mutationClock: clock(1),
			...enabled,
		});
		const pending = messageRow(
			'2',
			new UserMessage('', 'send once', undefined, { clientRequestId: 'request-1' }),
		);
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [assistantRow('1', 'existing'), pending],
				mutationClock: clock(2, 0, 2),
				...enabled,
			}),
		).toBe('send once');
		const durable = { ...pending, id: '3', ordinal: 3 };
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [assistantRow('1', 'existing'), durable],
				mutationClock: clock(3, 3, 2),
				...enabled,
			}),
		).toBeNull();
	});

	it('does not repeat a floating permission when its transcript row replaces it', () => {
		const announcer = new ConversationFeedAnnouncerState();
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: [assistantRow('1', 'existing')],
			mutationClock: clock(1),
			...enabled,
		});
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [assistantRow('1', 'existing')],
				mutationClock: clock(2, 0, 2),
				...enabled,
				floatingPermissionOccurrences: ['incarnation-1'],
			}),
		).toBe('Permission required');
		const permission = messageRow(
			'2',
			new PermissionRequestMessage(
				'',
				'incarnation-1',
				new BashToolUseMessage('', 'tool-1', 'pwd'),
			),
		);
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [assistantRow('1', 'existing'), permission],
				mutationClock: clock(3, 3, 2),
				...enabled,
			}),
		).toBeNull();
	});

	it('announces distinct permission occurrences independently', () => {
		const announcer = new ConversationFeedAnnouncerState();
		const existing = assistantRow('1', 'existing');
		const first = messageRow(
			'2',
			new PermissionRequestMessage(
				'',
				'incarnation-1',
				new BashToolUseMessage('', 'tool-1', 'printf first'),
			),
		);
		const second = messageRow(
			'3',
			new PermissionRequestMessage(
				'',
				'incarnation-2',
				new BashToolUseMessage('', 'tool-2', 'printf second'),
			),
		);
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: [existing],
			mutationClock: clock(1),
			...enabled,
		});

		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [existing, first],
				mutationClock: clock(2, 2, 2),
				...enabled,
			}),
		).toBe('Permission required');
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [existing, first, second],
				mutationClock: clock(3, 3, 2),
				...enabled,
			}),
		).toBe('Permission required');
	});

	it('does not replay a hidden pending user message after its durable echo arrives', () => {
		const announcer = new ConversationFeedAnnouncerState();
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: [assistantRow('1', 'existing')],
			mutationClock: clock(1),
			...enabled,
		});
		const pending = messageRow(
			'2',
			new UserMessage('', 'send once', undefined, { clientRequestId: 'request-1' }),
		);
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [assistantRow('1', 'existing'), pending],
				mutationClock: clock(2, 0, 2),
				...enabled,
				visible: false,
			}),
		).toBe('');
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [assistantRow('1', 'existing'), pending],
				mutationClock: clock(2, 0, 2),
				...enabled,
			}),
		).toBeNull();
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [assistantRow('1', 'existing'), { ...pending, id: '3', ordinal: 3 }],
				mutationClock: clock(3, 3, 2),
				...enabled,
			}),
		).toBeNull();
	});

	it('does not replay a hidden floating permission after its transcript row arrives', () => {
		const announcer = new ConversationFeedAnnouncerState();
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: [assistantRow('1', 'existing')],
			mutationClock: clock(1),
			...enabled,
		});
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [assistantRow('1', 'existing')],
				mutationClock: clock(2, 0, 2),
				...enabled,
				visible: false,
				floatingPermissionOccurrences: ['incarnation-1'],
			}),
		).toBe('');
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [assistantRow('1', 'existing')],
				mutationClock: clock(2, 0, 2),
				...enabled,
				floatingPermissionOccurrences: ['incarnation-1'],
			}),
		).toBeNull();
		const permission = messageRow(
			'2',
			new PermissionRequestMessage(
				'',
				'incarnation-1',
				new BashToolUseMessage('', 'tool-1', 'pwd'),
			),
		);
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [assistantRow('1', 'existing'), permission],
				mutationClock: clock(3, 3, 2),
				...enabled,
			}),
		).toBeNull();
	});

	it('retains an active floating permission lineage at the bounded history limit', () => {
		const announcer = new ConversationFeedAnnouncerState();
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: [assistantRow('1', 'existing')],
			mutationClock: clock(1),
			...enabled,
		});
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [assistantRow('1', 'existing')],
				mutationClock: clock(2, 0, 2),
				...enabled,
				floatingPermissionOccurrences: ['incarnation-1'],
			}),
		).toBe('Permission required');

		const historicalPermissions = Array.from({ length: 513 }, (_, index) =>
			messageRow(
				String(index + 2),
				new PermissionRequestMessage(
					'',
					`incarnation-history-${index}`,
					new BashToolUseMessage('', `tool-${index}`, 'pwd'),
				),
			),
		);
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [assistantRow('1', 'existing'), ...historicalPermissions],
				mutationClock: clock(3, 3, 2),
				...enabled,
				visible: false,
				floatingPermissionOccurrences: ['incarnation-1'],
			}),
		).toBe('');

		const durablePermission = messageRow(
			'515',
			new PermissionRequestMessage(
				'',
				'incarnation-1',
				new BashToolUseMessage('', 'tool-active', 'pwd'),
			),
		);
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [assistantRow('1', 'existing'), ...historicalPermissions, durablePermission],
				mutationClock: clock(4, 4, 2),
				...enabled,
			}),
		).toBeNull();
	});
});

describe('ConversationFeedAnnouncementBatcher', () => {
	beforeEach(() => vi.useFakeTimers());
	afterEach(() => vi.useRealTimers());

	it('batches rapid streamed fragments without splitting words', () => {
		const publish = vi.fn<(text: string) => void>();
		const batcher = new ConversationFeedAnnouncementBatcher(publish);

		batcher.enqueue({
			kind: 'announce',
			chunks: [{ kind: 'stream', rowId: 'assistant-1', source: 'hel' }],
		});
		vi.advanceTimersByTime(100);
		batcher.enqueue({
			kind: 'announce',
			chunks: [{ kind: 'stream', rowId: 'assistant-1', source: 'lo world' }],
		});

		expect(publish).not.toHaveBeenCalled();
		vi.advanceTimersByTime(CHAT_FEED_ANNOUNCEMENT_BATCH_MS - 100);
		expect(publish).toHaveBeenCalledOnce();
		expect(publish).toHaveBeenCalledWith('hello world');
	});

	it('keeps distinct rows and actions as separate semantic chunks', () => {
		const publish = vi.fn<(text: string) => void>();
		const batcher = new ConversationFeedAnnouncementBatcher(publish);

		batcher.enqueue({
			kind: 'announce',
			chunks: [
				{ kind: 'stream', rowId: 'assistant-1', source: 'First response' },
				{ kind: 'discrete', text: 'Permission required' },
				{ kind: 'stream', rowId: 'assistant-2', source: 'Second response' },
			],
		});
		vi.advanceTimersByTime(CHAT_FEED_ANNOUNCEMENT_BATCH_MS);

		expect(publish).toHaveBeenCalledWith('First response\nPermission required\nSecond response');
	});

	it('cancels queued speech when the announcement surface clears', () => {
		const publish = vi.fn<(text: string) => void>();
		const batcher = new ConversationFeedAnnouncementBatcher(publish);
		batcher.enqueue({
			kind: 'announce',
			chunks: [{ kind: 'stream', rowId: 'assistant-1', source: 'stale response' }],
		});

		batcher.enqueue({ kind: 'clear' });
		expect(publish).toHaveBeenCalledOnce();
		expect(publish).toHaveBeenCalledWith('');
		vi.advanceTimersByTime(CHAT_FEED_ANNOUNCEMENT_BATCH_MS);
		expect(publish).toHaveBeenCalledOnce();
	});

	it('keeps a muted tile quiet across live appends and announces only new output on return', () => {
		const publish = vi.fn<(text: string) => void>();
		const batcher = new ConversationFeedAnnouncementBatcher(publish);
		const announcer = new ConversationFeedAnnouncerState();
		const rows = [assistantRow('1', 'Initial')];
		const update = (visible: boolean) => {
			const result = announcer.reconcileUpdate({
				...enabled, visible, surfaceIdentity: 'tile', rows: [...rows],
				mutationClock: clock(rows.length, rows.length),
			});
			if (result) batcher.enqueue(result);
		};
		update(true);
		rows.push(assistantRow('2', 'Before switching'));
		update(true);
		vi.advanceTimersByTime(CHAT_FEED_ANNOUNCEMENT_BATCH_MS);
		publish.mockClear();

		rows.push(assistantRow('3', 'Queued before switching'));
		update(true);
		update(false);
		for (let ordinal = 4; ordinal <= 8; ordinal++) {
			rows.push(assistantRow(String(ordinal), 'Background response'));
			update(false);
		}
		update(true);
		vi.advanceTimersByTime(CHAT_FEED_ANNOUNCEMENT_BATCH_MS);
		expect(publish.mock.calls).toEqual([['']]);

		rows.push(assistantRow('9', 'After switching'));
		update(true);
		vi.advanceTimersByTime(CHAT_FEED_ANNOUNCEMENT_BATCH_MS);
		expect(publish.mock.calls).toEqual([[''], ['After switching']]);
	});
});

describe('assistant-progress announcements', () => {
	beforeEach(() => vi.useFakeTimers());
	afterEach(() => vi.useRealTimers());

	const TS = '2026-01-01T00:00:00.000Z';

	function createFeedPipeline(initial: readonly ChatMessage[]) {
		const ledger = initial.map((message, index) => ({ ordinal: index + 1, message }));
		let lastOrdinal = ledger.length;
		let dataRevision = 0;
		let lastResponseRevisionByMessageType: Record<string, number> = {};
		let lastRevisionByKind: Record<ConversationFeedMutationKind, number> = {
			...EMPTY_CONVERSATION_FEED_MUTATION_REVISIONS,
		};
		const syncTypes = (added: readonly { ordinal: number; message: ChatMessage }[]) => {
			dataRevision += 1;
			const types = responseMessageTypesAfter(added, added[0].ordinal - 1);
			lastResponseRevisionByMessageType = {
				...lastResponseRevisionByMessageType,
				...Object.fromEntries(types.map((type) => [type, dataRevision])),
			};
		};
		const toRows = () =>
			ledger.map((entry) => ({
				kind: 'message' as const,
				id: `generation-1:${entry.ordinal}`,
				ordinal: entry.ordinal,
				message: entry.message,
			}));
		return {
			append(messages: readonly ChatMessage[]) {
				const added = messages.map((message) => ({ ordinal: ++lastOrdinal, message }));
				ledger.push(...added);
				syncTypes(added);
				lastRevisionByKind = { ...lastRevisionByKind, 'live-append': dataRevision };
				return toRows();
			},
			appendOutsideWindow(messages: readonly ChatMessage[]) {
				const added = messages.map((message) => ({ ordinal: ++lastOrdinal, message }));
				ledger.push(...added);
				syncTypes(added);
				lastRevisionByKind = { ...lastRevisionByKind, 'live-append': dataRevision };
			},
			recordPresentationChange() {
				dataRevision += 1;
				lastRevisionByKind = { ...lastRevisionByKind, 'presentation-structure': dataRevision };
			},
			rows: toRows,
			clock: (): ConversationFeedMutationClock => ({
				dataRevision,
				lastResponseRevisionByMessageType,
				lastRevisionByKind,
			}),
		};
	}

	it('flattens Markdown like assistant text in announcementForAppendedRow', () => {
		const row = messageRow(
			'2',
			new AssistantProgressMessage(TS, '**Inspecting** [repo](https://example.com) layout'),
		);
		expect(announcementForAppendedRow(row, [])).toBe('Inspecting repo layout');
	});

	it('announces live progress once and never repeats it on presentation changes or later appends', () => {
		const pipeline = createFeedPipeline([new UserMessage(TS, 'prompt')]);
		const announcer = new ConversationFeedAnnouncerState();
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: pipeline.rows(),
				mutationClock: pipeline.clock(),
				...enabled,
			}),
		).toBe('');

		const withProgress = pipeline.append([new AssistantProgressMessage(TS, '**Inspecting** repo layout')]);
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: withProgress,
				mutationClock: pipeline.clock(),
				...enabled,
			}),
		).toBe('Summarized\nInspecting repo layout');

		pipeline.recordPresentationChange();
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: withProgress,
				mutationClock: pipeline.clock(),
				...enabled,
			}),
		).toBeNull();

		const withThinking = pipeline.append([new ThinkingMessage(TS, 'silent reasoning')]);
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: withThinking,
				mutationClock: pipeline.clock(),
				...enabled,
			}),
		).toBeNull();

		const withReply = pipeline.append([new AssistantMessage(TS, 'final reply')]);
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: withReply,
				mutationClock: pipeline.clock(),
				...enabled,
			}),
		).toBe('final reply');
	});

	it('keeps announcing progress and assistant messages with identical words without content deduplication', () => {
		const pipeline = createFeedPipeline([new UserMessage(TS, 'prompt')]);
		const announcer = new ConversationFeedAnnouncerState();
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: pipeline.rows(),
			mutationClock: pipeline.clock(),
			...enabled,
		});

		const afterProgress = pipeline.append([new AssistantProgressMessage(TS, 'Same words')]);
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: afterProgress,
				mutationClock: pipeline.clock(),
				...enabled,
			}),
		).toBe('Summarized\nSame words');

		const afterBoth = pipeline.append([new AssistantMessage(TS, 'Same words')]);
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: afterBoth,
				mutationClock: pipeline.clock(),
				...enabled,
			}),
		).toBe('Same words');

		const batchRows = pipeline.append([
			new AssistantProgressMessage(TS, 'Identical batch'),
			new AssistantMessage(TS, 'Identical batch'),
		]);
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: batchRows,
				mutationClock: pipeline.clock(),
				...enabled,
			}),
		).toBe('Summarized\nIdentical batch\nIdentical batch');

		const publish = vi.fn();
		const batcher = new ConversationFeedAnnouncementBatcher(publish);
		batcher.enqueue({
			kind: 'announce',
			chunks: [
				{ kind: 'stream', rowId: 'generation-1:20', source: 'Same words' },
				{ kind: 'stream', rowId: 'generation-1:21', source: 'Same words' },
			],
		});
		vi.advanceTimersByTime(CHAT_FEED_ANNOUNCEMENT_BATCH_MS);
		expect(publish).toHaveBeenCalledTimes(1);
		expect(publish).toHaveBeenCalledWith('Same words\nSame words');
		batcher.destroy();
	});

	it('announces one detached status when progress arrives outside a live window', () => {
		const pipeline = createFeedPipeline([new UserMessage(TS, 'prompt'), new AssistantMessage(TS, 'older')]);
		const announcer = new ConversationFeedAnnouncerState();
		const olderRows = pipeline.rows();
		const input = {
			surfaceIdentity: 'chat:generation',
			rows: olderRows,
			mutationClock: pipeline.clock(),
			...enabled,
			pinnedToBottom: false,
			isLiveWindow: false,
		};
		expect(announcer.reconcile(input)).toBe('');

		pipeline.appendOutsideWindow([new AssistantProgressMessage(TS, 'Background progress')]);
		expect(
			announcer.reconcile({ ...input, mutationClock: pipeline.clock() }),
		).toBe('New response available');

		pipeline.appendOutsideWindow([new AssistantProgressMessage(TS, 'More background progress')]);
		expect(
			announcer.reconcile({ ...input, mutationClock: pipeline.clock() }),
		).toBeNull();
	});

	it('announces one detached status when progress arrives while scrolled up in a live window', () => {
		const pipeline = createFeedPipeline([new UserMessage(TS, 'prompt')]);
		const announcer = new ConversationFeedAnnouncerState();
		const input = {
			surfaceIdentity: 'chat:generation',
			rows: pipeline.rows(),
			mutationClock: pipeline.clock(),
			...enabled,
			pinnedToBottom: false,
			isLiveWindow: true,
		};
		announcer.reconcile(input);

		const afterProgress = pipeline.append([new AssistantProgressMessage(TS, 'Progress while scrolled up')]);
		expect(
			announcer.reconcile({ ...input, rows: afterProgress, mutationClock: pipeline.clock() }),
		).toBe('New response available');

		const afterSecond = pipeline.append([new AssistantProgressMessage(TS, 'Another progress update')]);
		expect(
			announcer.reconcile({ ...input, rows: afterSecond, mutationClock: pipeline.clock() }),
		).toBeNull();
	});
});

describe('assistant-progress in-place extension announcements', () => {
	it('announces only the appended suffix when an existing progress row extends', () => {
		const rowId = 'generation-1:2';
		const announcer = new ConversationFeedAnnouncerState();
		const baseClock = {
			dataRevision: 1,
			lastResponseRevisionByMessageType: {},
			lastRevisionByKind: { ...EMPTY_CONVERSATION_FEED_MUTATION_REVISIONS },
		};
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: [{ kind: 'message', id: rowId, message: new AssistantProgressMessage('2026-01-01T00:00:00.000Z', 'Inspecting') }],
			mutationClock: baseClock,
			...enabled,
		});

		const nextClock = {
			dataRevision: 2,
			lastResponseRevisionByMessageType: {},
			lastRevisionByKind: { ...EMPTY_CONVERSATION_FEED_MUTATION_REVISIONS, 'live-append': 2 },
		};
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: [{ kind: 'message', id: rowId, message: new AssistantProgressMessage('2026-01-01T00:00:00.000Z', 'Inspecting repo files') }],
				mutationClock: nextClock,
				...enabled,
			}),
		).toBe('repo files');
	});
});

describe('assistant-progress live hint prefix per new row', () => {
	it('announces Summarized once before each newly appended progress row and never on later rows or suffixes', () => {
		const announcer = new ConversationFeedAnnouncerState();
		const baseClock = {
			dataRevision: 1,
			lastResponseRevisionByMessageType: {},
			lastRevisionByKind: { ...EMPTY_CONVERSATION_FEED_MUTATION_REVISIONS },
		};
		const initialRow = {
			kind: 'message' as const,
			id: 'generation-1:0',
			message: new AssistantMessage('2026-01-01T00:00:00.000Z', 'Earlier reply'),
		};
		announcer.reconcile({
			surfaceIdentity: 'chat:generation',
			rows: [initialRow],
			mutationClock: baseClock,
			...enabled,
		});

		const appendedClock = {
			dataRevision: 2,
			lastResponseRevisionByMessageType: { 'assistant-progress': 2 },
			lastRevisionByKind: { ...EMPTY_CONVERSATION_FEED_MUTATION_REVISIONS, 'live-append': 2 },
		};
		const rows = [
			initialRow,
			{ kind: 'message' as const, id: 'generation-1:1', message: new AssistantProgressMessage('2026-01-01T00:00:00.000Z', 'First update') },
			{ kind: 'message' as const, id: 'generation-1:2', message: new AssistantProgressMessage('2026-01-01T00:00:00.000Z', 'Second update') },
		];
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows,
				mutationClock: appendedClock,
				...enabled,
			}),
		).toBe('Summarized\nFirst update\nSummarized\nSecond update');

		const laterClock = {
			dataRevision: 3,
			lastResponseRevisionByMessageType: { 'assistant-progress': 3 },
			lastRevisionByKind: { ...EMPTY_CONVERSATION_FEED_MUTATION_REVISIONS, 'live-append': 3 },
		};
		const extended = [
			initialRow,
			{ kind: 'message' as const, id: 'generation-1:1', message: new AssistantProgressMessage('2026-01-01T00:00:00.000Z', 'First update extended') },
			{ kind: 'message' as const, id: 'generation-1:2', message: new AssistantProgressMessage('2026-01-01T00:00:00.000Z', 'Second update') },
		];
		expect(
			announcer.reconcile({
				surfaceIdentity: 'chat:generation',
				rows: extended,
				mutationClock: laterClock,
				...enabled,
			}),
		).toBe('extended');
	});
});
