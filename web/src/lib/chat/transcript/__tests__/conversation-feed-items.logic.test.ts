import { describe, expect, it } from 'vitest';
import {
	AgentSwitchMessage,
	AssistantMessage,
	CommandOutputMessage,
	CommandResultMessage,
	AskUserQuestionToolUseMessage,
	BashToolUseMessage,
	EditToolUseMessage,
	ExecToolUseMessage,
	ExitPlanModeToolUseMessage,
	ExternalToolUseMessage,
	GarconScriptToolUseMessage,
	GarconScriptUpdateMessage,
	GlobToolUseMessage,
	PermissionCancelledMessage,
	PermissionExpiredMessage,
	PermissionRequestMessage,
	PermissionResolvedMessage,
	ReadToolUseMessage,
	ToolResultMessage,
	UserMessage,
	WriteStdinToolUseMessage,
	WriteToolUseMessage,
	type ChatMessage,
} from '$shared/chat-types';
import { compileHiddenBashCommandPatterns } from '$lib/chat/transcript/hidden-bash-commands.js';
import {
	ConversationToolPairing,
	buildConversationFeedRenderModel,
	conversationFeedItemLayout,
	filterHiddenToolRenderItems,
	visiblePendingPermissionRequests,
} from '$lib/chat/transcript/conversation-feed-items.js';
import type { LocalNoticeRow } from '$lib/chat/transcript/local-notice.js';
import type { PendingPermissionRequest } from '$lib/types/chat';

const TS = '2026-05-29T00:00:00.000Z';

it('retains use/result pairing when a successful result has no visible body', () => {
	const tool = new ExternalToolUseMessage(TS, 'custom', 'example', {});
	for (const [content, layout] of [[{}, 'hidden'], [{ items: [] }, 'hidden'], [{ raw: 'done' }, 'standard']] as const) {
		const result = new ToolResultMessage(TS, tool.toolId, content, false);
		const model = buildConversationFeedRenderModel(rows([tool, result]));
		expect(model.toolResultByUseRowId.get('row-0')).toBe(result);
		expect(model.toolResultRowIdByUseRowId.get('row-0')).toBe('row-1');
		expect(conversationFeedItemLayout(model.items[1])).toBe(layout);
	}
});

it.each([
	new BashToolUseMessage(TS, 'invalid', ''),
	new ReadToolUseMessage(TS, 'invalid', ''),
	new WriteToolUseMessage(TS, 'invalid', ''),
	new EditToolUseMessage(TS, 'invalid', ''),
	new ExecToolUseMessage(TS, 'invalid', '', 'javascript'),
	new ExecToolUseMessage(TS, 'invalid', '', 'powershell'),
])('keeps the paired $type error visible while suppressing successful results', (tool) => {
	for (const isError of [false, true]) {
		const result = new ToolResultMessage(TS, tool.toolId, { raw: 'synthetic diagnostic' }, isError);
		const model = buildConversationFeedRenderModel(rows([tool, result]));
		expect(model.toolResultByUseRowId.get('row-0')).toBe(result);
		expect(model.items[1]).toMatchObject({ pairedToolUse: tool });
		expect(conversationFeedItemLayout(model.items[1])).toBe(isError ? 'standard' : 'hidden');
	}
});

it.each([
	new BashToolUseMessage(TS, 'denied', 'rg no-match'),
	new ReadToolUseMessage(TS, 'denied', 'file.txt'),
	new WriteToolUseMessage(TS, 'denied', 'file.txt'),
	new EditToolUseMessage(TS, 'denied', 'file.txt'),
	new EditToolUseMessage(TS, 'dynamic'),
])('preserves ordinary $type failure suppression', (tool) => {
	const result = new ToolResultMessage(TS, tool.toolId, { raw: 'Denied by user' }, true);
	const model = buildConversationFeedRenderModel(rows([tool, result]));
	expect(conversationFeedItemLayout(model.items[1])).toBe('hidden');
});

it('keeps duplicate command output records separately visible without mutating durable messages', () => {
	const context = { executorId: 'local', projectPath: '/original' };
	const first = new CommandOutputMessage(TS, 'command-1', 'stdout', 'markdown', '```ts\nconst ', context);
	const second = new CommandOutputMessage(TS, 'command-1', 'stdout', 'markdown', 'n = 1;\n```', context, first.content.length);
	const result = new CommandResultMessage(TS, 'command-1', { outcome: 'finished', exitCode: 0, signal: null,
		capture: 'complete', cwd: { kind: 'reported', path: '/original' } });
	const items = buildConversationFeedRenderModel(rows([first, second, result])).items;
	expect(items).toHaveLength(3);
	expect(items[0]).toMatchObject({ id: 'row-0', message: { ...first, format: 'plain' } });
	expect(items[1]).toMatchObject({ id: 'row-1', message: { ...second, format: 'plain' } });
	expect(conversationFeedItemLayout(items[0])).toBe('standard');
	expect(conversationFeedItemLayout(items[1])).toBe('standard');
	expect(first.content).toBe('```ts\nconst ');
	expect(first.format).toBe('markdown');
	expect(buildConversationFeedRenderModel(rows([second])).items[0]).toMatchObject({ message: { ...second, format: 'plain' } });
});

it('does not combine output across missing rows or command boundaries', () => {
	const context = { executorId: 'local', projectPath: '/original' };
	const messages = rows([
		new CommandOutputMessage(TS, 'command-1', 'stdout', 'markdown', 'first', context),
		new CommandOutputMessage(TS, 'command-1', 'stdout', 'markdown', 'second', context),
		new CommandOutputMessage(TS, 'command-2', 'stdout', 'markdown', 'third', context),
	]);
	messages[1].ordinal = 3;
	messages[2].ordinal = 4;
	expect(buildConversationFeedRenderModel(messages).items.map(conversationFeedItemLayout)).toEqual(['standard', 'standard', 'standard']);
});

function rows(messages: ChatMessage[]) {
	return messages.map((message, index) => ({
		kind: 'message' as const,
		id: `row-${index}`,
		ordinal: index + 1,
		message,
	}));
}

function notice(content: string): LocalNoticeRow {
	return {
		kind: 'local-notice',
		id: `notice-${content}`,
		noticeType: 'warning',
		content,
		timestamp: TS,
	};
}

function questionTool(toolId: string): AskUserQuestionToolUseMessage {
	return new AskUserQuestionToolUseMessage(TS, toolId, undefined, [
		{
			id: 'Which mode?',
			prompt: 'Which mode?',
			header: 'Mode',
			allowMultiple: false,
			options: [
				{ id: 'Fast', label: 'Fast', description: 'Quick path.' },
				{ id: 'Careful', label: 'Careful', description: 'Detailed path.' },
			],
		},
	]);
}

function pendingPermission(
	permissionOccurrenceId: string,
	toolId = permissionOccurrenceId,
): PendingPermissionRequest {
	return {
		permissionOccurrenceId,
		requestedTool: questionTool(toolId),
		chatId: 'chat-1',
		receivedAt: new Date(TS),
	};
}

describe('buildConversationFeedRenderModel', () => {
	it('[TLV5-UX.08-WEB-UNIT-01] keeps every renderable transcript message in exact source order', () => {
		const messages = [
			new UserMessage(TS, 'start'),
			new BashToolUseMessage(TS, 'bash-1', 'pwd'),
			new ToolResultMessage(TS, 'bash-1', { content: '/tmp' }, false),
			new BashToolUseMessage(TS, 'bash-2', 'rg foo'),
			new ReadToolUseMessage(TS, 'read-1', '/tmp/a.ts'),
			new ReadToolUseMessage(TS, 'read-2', '/tmp/b.ts'),
			new AssistantMessage(TS, 'done'),
		];

		const model = buildConversationFeedRenderModel(rows(messages));

		expect(model.items.map((item) => item.id)).toEqual([
			'row-0',
			'row-1',
			'row-2',
			'row-3',
			'row-4',
			'row-5',
			'row-6',
		]);
		expect(
			model.items.flatMap((item) => (item.kind === 'message' ? [item.message.type] : [])),
		).toEqual([
			'user-message',
			'bash-tool-use',
			'tool-result',
			'bash-tool-use',
			'read-tool-use',
			'read-tool-use',
			'assistant-message',
		]);
		expect(model.items.map((item) => item.index)).toEqual([0, 1, 2, 3, 4, 5, 6]);
		expect(model.toolResultByUseRowId.get('row-1')).toBe(messages[2]);
		expect(model.toolResultRowIdByUseRowId.get('row-1')).toBe('row-2');
		expect(model.items[2]).toMatchObject({ pairedToolUse: messages[1] });
	});

	it('filters each hidden tool row without changing the remaining order', () => {
		const model = buildConversationFeedRenderModel(
			rows([
				new UserMessage(TS, 'start'),
				new BashToolUseMessage(TS, 'bash-1', 'pwd'),
				new ToolResultMessage(TS, 'bash-1', { raw: '/tmp' }, false),
				new ExecToolUseMessage(TS, 'exec-1', 'text("ok")', 'javascript'),
				new ToolResultMessage(TS, 'exec-1', { raw: 'ok' }, false),
				new BashToolUseMessage(TS, 'bash-2', 'rg foo'),
				new AssistantMessage(TS, 'done'),
			]),
		);

		const visibleTypes = (hiddenToolTypes: readonly string[]) =>
			filterHiddenToolRenderItems(model.items, hiddenToolTypes).flatMap((item) =>
				item.kind === 'message' ? [item.message.type] : [],
			);

		expect(visibleTypes(['bash-tool-use'])).toEqual([
			'user-message',
			'exec-tool-use',
			'tool-result',
			'assistant-message',
		]);
		expect(visibleTypes(['exec-tool-use'])).toEqual([
			'user-message',
			'bash-tool-use',
			'tool-result',
			'bash-tool-use',
			'assistant-message',
		]);
		expect(filterHiddenToolRenderItems(model.items, [])).toBe(model.items);
	});

	it('hides bash rows matching a command pattern together with their paired result', () => {
		const model = buildConversationFeedRenderModel(
			rows([
				new UserMessage(TS, 'start'),
				new BashToolUseMessage(TS, 'bash-1', 'git status'),
				new ToolResultMessage(TS, 'bash-1', { raw: 'clean' }, false),
				new BashToolUseMessage(TS, 'bash-2', 'rg foo'),
				new ToolResultMessage(TS, 'bash-2', { raw: 'bar' }, false),
				new AssistantMessage(TS, 'done'),
			]),
		);
		const hiddenBashCommands = compileHiddenBashCommandPatterns([
			{ pattern: 'git *', mode: 'glob' },
		]);
		if (!hiddenBashCommands) throw new Error('expected compiled bash command matcher');

		const visible = filterHiddenToolRenderItems(model.items, [], hiddenBashCommands);

		expect(visible.flatMap((item) => (item.kind === 'message' ? [item.message.type] : []))).toEqual(
			['user-message', 'bash-tool-use', 'tool-result', 'assistant-message'],
		);
		expect(filterHiddenToolRenderItems(model.items, [], null)).toBe(model.items);
	});

	it('keeps permission requests and write-stdin rows visible when a bash pattern matches', () => {
		const requestedBash = new BashToolUseMessage(TS, 'bash-1', 'git status');
		const model = buildConversationFeedRenderModel(
			rows([
				new PermissionRequestMessage(TS, 'permission-1', requestedBash),
				new WriteStdinToolUseMessage(TS, 'stdin-1', { chars: 'continue' }),
			]),
		);
		const hiddenBashCommands = compileHiddenBashCommandPatterns([
			{ pattern: 'git *', mode: 'glob' },
		]);
		if (!hiddenBashCommands) throw new Error('expected compiled bash command matcher');

		const visible = filterHiddenToolRenderItems(model.items, [], hiddenBashCommands);

		expect(visible.flatMap((item) => (item.kind === 'message' ? [item.message.type] : []))).toEqual(
			['permission-request', 'write-stdin-tool-use'],
		);
	});

	it('leaves an unpaired result for the layout stage to hide without guessing its tool type', () => {
		const model = buildConversationFeedRenderModel(
			rows([new ToolResultMessage(TS, 'outside-window', { raw: 'result' }, false)]),
		);
		const hiddenBashCommands = compileHiddenBashCommandPatterns([
			{ pattern: 'git *', mode: 'glob' },
		]);
		if (!hiddenBashCommands) throw new Error('expected compiled bash command matcher');

		const filtered = filterHiddenToolRenderItems(model.items, [], hiddenBashCommands);

		expect(filtered).toHaveLength(1);
		expect(conversationFeedItemLayout(filtered[0])).toBe('hidden');
	});

	it('assigns layout only to rows with visible standalone presentation', () => {
		const model = buildConversationFeedRenderModel(
			rows([
				new BashToolUseMessage(TS, 'bash-1', 'pwd'),
				new ToolResultMessage(TS, 'bash-1', { raw: '/tmp' }, false),
				new GlobToolUseMessage(TS, 'glob-1', '**/*.ts'),
				new ToolResultMessage(TS, 'glob-1', { filenames: ['a.ts'] }, false),
				questionTool('question-1'),
				new ToolResultMessage(
					TS,
					'question-1',
					{ toolUseResult: { answers: { 'Which mode?': 'Careful' } } },
					false,
				),
				new PermissionResolvedMessage(TS, 'incarnation-1', true),
			]),
		);

		expect(model.items.map(conversationFeedItemLayout)).toEqual([
			'standard',
			'hidden',
			'standard',
			'standard',
			'hidden',
			'permission',
			'hidden',
		]);
	});

	it('uses transcript row identity even when providers repeat tool ids', () => {
		const items = buildConversationFeedRenderModel(
			rows([
				new BashToolUseMessage(TS, 'duplicate-tool', 'pwd'),
				new BashToolUseMessage(TS, 'duplicate-tool', 'ls'),
				new ReadToolUseMessage(TS, 'duplicate-tool', '/tmp/a.ts'),
				new ReadToolUseMessage(TS, 'duplicate-tool', '/tmp/b.ts'),
			]),
		).items;

		expect(items.map((item) => item.id)).toEqual(['row-0', 'row-1', 'row-2', 'row-3']);
		expect(new Set(items.map((item) => item.id)).size).toBe(items.length);
	});

	it('keeps paired results and permission terminals as standalone rows', () => {
		const tool = new ExecToolUseMessage(TS, 'exec-1', 'text("ok")', 'javascript');
		const result = new ToolResultMessage(TS, 'exec-1', { raw: 'ok' }, false);
		const model = buildConversationFeedRenderModel(
			rows([
				tool,
				result,
				new PermissionResolvedMessage(TS, 'incarnation-1', true),
				new PermissionCancelledMessage(TS, 'incarnation-2', 'cancelled'),
				new PermissionExpiredMessage(TS, 'incarnation-3'),
				new AssistantMessage(TS, 'done'),
			]),
		);

		expect(model.items.map((item) => item.id)).toEqual([
			'row-0',
			'row-1',
			'row-2',
			'row-3',
			'row-4',
			'row-5',
		]);
		expect(model.toolResultByUseRowId.get('row-0')).toBe(result);
		expect(model.items[1]).toMatchObject({ pairedToolUse: tool });
		expect(conversationFeedItemLayout(model.items[4])).toBe('hidden');
		expect(model.permissionTerminalByOccurrence.get('incarnation-1')).toEqual({
			permissionOccurrenceId: 'incarnation-1',
			state: 'resolved',
			allowed: true,
		});
		expect(model.permissionTerminalByOccurrence.get('incarnation-2')).toEqual({
			permissionOccurrenceId: 'incarnation-2',
			state: 'cancelled',
			reason: 'cancelled',
		});
		expect(model.permissionTerminalByOccurrence.get('incarnation-3')).toEqual({
			permissionOccurrenceId: 'incarnation-3',
			state: 'cancelled',
			reason: 'expired',
		});
	});

	it('[TLV5-PERM.08-WEB-UNIT-01] keeps terminal state separate across permission occurrences', () => {
		const first = new PermissionCancelledMessage(TS, 'first-occurrence', 'cancelled');
		const second = new PermissionResolvedMessage(TS, 'second-occurrence', true);
		const model = buildConversationFeedRenderModel(rows([first, second]));

		expect(model.permissionTerminalByOccurrence.size).toBe(2);
		expect([...model.permissionTerminalByOccurrence.values()].map((terminal) => (
			terminal.permissionOccurrenceId
		))).toEqual(['first-occurrence', 'second-occurrence']);
	});

	it('projects answer fields only for answered permission resolutions', () => {
		const model = buildConversationFeedRenderModel(rows([
			new PermissionResolvedMessage(TS, 'answered', true, {
				type: 'ask-user-question-response',
				outcome: 'answered',
				answers: [
					{ questionId: 'mode', selectedOptionIds: ['careful'] },
					{ questionId: 'details', selectedOptionIds: [], text: '  Custom\nconstraint  ' },
					{ questionId: 'with-note', selectedOptionIds: ['careful'], text: '  Only tests\n ' },
					{ questionId: '__proto__', selectedOptionIds: [], text: 'Prototype-safe answer' },
				],
			}),
			new PermissionResolvedMessage(TS, 'empty', true, {
				type: 'ask-user-question-response',
				outcome: 'answered',
				answers: [],
			}),
			new PermissionResolvedMessage(TS, 'skipped', false, {
				type: 'ask-user-question-response',
				outcome: 'skipped',
			}),
			new PermissionResolvedMessage(TS, 'plain', true),
		]));

		expect(Object.fromEntries(model.permissionTerminalByOccurrence)).toStrictEqual({
			answered: {
				permissionOccurrenceId: 'answered',
				state: 'resolved',
				allowed: true,
				selectedQuestionOptions: {
					mode: ['careful'], details: [], 'with-note': ['careful'], ['__proto__']: [],
				},
				questionTextAnswers: {
					details: '  Custom\nconstraint  ', 'with-note': '  Only tests\n ', ['__proto__']: 'Prototype-safe answer',
				},
			},
			empty: {
				permissionOccurrenceId: 'empty',
				state: 'resolved',
				allowed: true,
				selectedQuestionOptions: {},
				questionTextAnswers: {},
			},
			skipped: {
				permissionOccurrenceId: 'skipped',
				state: 'resolved',
				allowed: false,
			},
			plain: {
				permissionOccurrenceId: 'plain',
				state: 'resolved',
				allowed: true,
			},
		});
	});

	it('pairs interleaved results to individual tool rows in source order', () => {
		const first = new GlobToolUseMessage(TS, 'glob-1', 'src/**/*.ts');
		const second = new GlobToolUseMessage(TS, 'glob-2', 'test/**/*.ts');
		const firstResult = new ToolResultMessage(
			TS,
			'glob-1',
			{ filenames: ['src/a.ts'], numFiles: 1 },
			false,
		);
		const secondResult = new ToolResultMessage(
			TS,
			'glob-2',
			{ filenames: ['test/a.ts'], numFiles: 1 },
			false,
		);
		const model = buildConversationFeedRenderModel(
			rows([first, second, firstResult, secondResult, new AssistantMessage(TS, 'done')]),
		);

		expect(model.items.map((item) => item.id)).toEqual([
			'row-0',
			'row-1',
			'row-2',
			'row-3',
			'row-4',
		]);
		expect(model.toolResultByUseRowId.get('row-0')).toBe(firstResult);
		expect(model.toolResultByUseRowId.get('row-1')).toBe(secondResult);
		expect(model.toolResultRowIdByUseRowId.get('row-0')).toBe('row-2');
		expect(model.toolResultRowIdByUseRowId.get('row-1')).toBe('row-3');
		expect(model.items[2]).toMatchObject({ pairedToolUse: first });
		expect(model.items[3]).toMatchObject({ pairedToolUse: second });
	});

	it('pairs repeated provider tool ids by exact FIFO occurrence', () => {
		const first = new BashToolUseMessage(TS, 'reused-tool', 'printf first');
		const firstResult = new ToolResultMessage(TS, 'reused-tool', { raw: 'first' }, false);
		const second = new BashToolUseMessage(TS, 'reused-tool', 'printf second');
		const secondResult = new ToolResultMessage(TS, 'reused-tool', { raw: 'second' }, false);
		const model = buildConversationFeedRenderModel(
			rows([first, firstResult, second, secondResult]),
		);

		expect(model.items.map((item) => item.id)).toEqual(['row-0', 'row-1', 'row-2', 'row-3']);
		expect(model.toolResultByUseRowId.get('row-0')).toBe(firstResult);
		expect(model.toolResultByUseRowId.get('row-2')).toBe(secondResult);
		expect(model.toolResultRowIdByUseRowId.get('row-0')).toBe('row-1');
		expect(model.toolResultRowIdByUseRowId.get('row-2')).toBe('row-3');
	});

	it('keeps a suffix result row mounted when its use arrives from an earlier page', () => {
		const tool = new GlobToolUseMessage(TS, 'glob-1', 'src/**/*.ts');
		const result = new ToolResultMessage(
			TS,
			'glob-1',
			{ filenames: ['src/a.ts'], numFiles: 1 },
			false,
		);
		const assistant = new AssistantMessage(TS, 'done');
		const resultRow = { kind: 'message' as const, id: 'row-2', ordinal: 2, message: result };
		const assistantRow = { kind: 'message' as const, id: 'row-3', ordinal: 3, message: assistant };

		const suffix = buildConversationFeedRenderModel([resultRow, assistantRow]);
		const prepended = buildConversationFeedRenderModel([
			{ kind: 'message', id: 'row-1', ordinal: 1, message: tool },
			resultRow,
			assistantRow,
		]);

		expect(suffix.items.map((item) => item.id)).toEqual(['row-2', 'row-3']);
		expect(prepended.items.map((item) => item.id)).toEqual(['row-1', 'row-2', 'row-3']);
		expect(prepended.toolResultByUseRowId.get('row-1')).toBe(result);
		expect(prepended.items[1]).toMatchObject({ pairedToolUse: tool });
	});

	it('keeps local notices as individual rows', () => {
		const localNotice = notice('Chat interrupted by user.');
		const items = buildConversationFeedRenderModel([
			{ kind: 'message', id: 'assistant-1', message: new AssistantMessage(TS, 'before') },
			localNotice,
			{ kind: 'message', id: 'assistant-2', message: new AssistantMessage(TS, 'after') },
		]).items;

		expect(items.map((item) => [item.kind, item.id])).toEqual([
			['message', 'assistant-1'],
			['local-notice', localNotice.id],
			['message', 'assistant-2'],
		]);
	});

	it('keeps an AskUserQuestion tool and its permission wrapper as separate rows', () => {
		const standalone = questionTool('tool-question');
		const explicit = new PermissionRequestMessage(
			TS,
			'incarnation-1',
			questionTool('tool-question'),
		);

		const model = buildConversationFeedRenderModel(rows([standalone, explicit]));

		expect(model.items.map((item) => item.id)).toEqual(['row-0', 'row-1']);
		expect(model.items[1]).toMatchObject({ kind: 'message', message: explicit });
	});

	it('keeps repeated AskUserQuestion tool ids as distinct canonical rows', () => {
		const firstStandalone = questionTool('reused-question');
		const secondStandalone = questionTool('reused-question');
		const firstWrapper = new PermissionRequestMessage(
			TS,
			'incarnation-1',
			questionTool('reused-question'),
		);
		const secondWrapper = new PermissionRequestMessage(
			TS,
			'incarnation-2',
			questionTool('reused-question'),
		);
		const laterStandalone = questionTool('reused-question');

		const model = buildConversationFeedRenderModel(
			rows([firstStandalone, secondStandalone, firstWrapper, secondWrapper, laterStandalone]),
		);

		expect(model.items.map((item) => item.id)).toEqual([
			'row-0',
			'row-1',
			'row-2',
			'row-3',
			'row-4',
		]);
	});

	it('keeps a permission wrapper that precedes repeated standalone tools in source order', () => {
		const wrapper = new PermissionRequestMessage(
			TS,
			'incarnation-1',
			questionTool('reused-question'),
		);

		const model = buildConversationFeedRenderModel(
			rows([wrapper, questionTool('reused-question'), questionTool('reused-question')]),
		);

		expect(model.items.map((item) => item.id)).toEqual(['row-0', 'row-1', 'row-2']);
	});

	it('suppresses only the answered question result represented by the matching wrapper occurrence', () => {
		const firstWrapper = new PermissionRequestMessage(
			TS,
			'incarnation-1',
			questionTool('reused-question'),
		);
		const firstResult = new ToolResultMessage(
			TS,
			'reused-question',
			{ toolUseResult: { answers: { 'Which mode?': 'Careful' } } },
			false,
		);
		const secondResult = new ToolResultMessage(
			TS,
			'reused-question',
			{ toolUseResult: { answers: { 'Which mode?': 'Fast' } } },
			false,
		);
		const model = buildConversationFeedRenderModel(
			rows([
				firstWrapper,
				questionTool('reused-question'),
				firstResult,
				questionTool('reused-question'),
				secondResult,
			]),
		);

		expect(model.items.map((item) => item.id)).toEqual([
			'row-0',
			'row-1',
			'row-2',
			'row-3',
			'row-4',
		]);
		expect(model.items.map(conversationFeedItemLayout)).toEqual([
			'permission',
			'hidden',
			'hidden',
			'hidden',
			'permission',
		]);
	});
});

describe('visiblePendingPermissionRequests', () => {
	it('does not inspect rows when there are no pending permissions', () => {
		const unreadable: ReturnType<typeof rows> = [];
		Object.defineProperty(unreadable, Symbol.iterator, { value() { throw new Error('Unexpected scan'); } });
		expect(visiblePendingPermissionRequests(unreadable, [])).toEqual([]);
	});

	it('returns pending requests without a visible transcript row', () => {
		const pending = [pendingPermission('perm-1'), pendingPermission('perm-2')];
		const visibleRows = rows([
			new AssistantMessage(TS, 'before'),
			new PermissionRequestMessage(TS, 'perm-1', questionTool('tool-1')),
		]);

		expect(visiblePendingPermissionRequests(visibleRows, pending)).toEqual([pending[1]]);
	});

	it('does not float an exit-plan request already represented by its canonical tool row', () => {
		const exitPlan = new ExitPlanModeToolUseMessage(TS, 'plan-1', 'Implement carefully.');
		const pending: PendingPermissionRequest = {
			permissionOccurrenceId: 'plan-exit-plan-1',
			requestedTool: exitPlan,
			chatId: 'chat-1',
			receivedAt: new Date(TS),
		};

		expect(visiblePendingPermissionRequests(rows([exitPlan]), [pending])).toEqual([]);
	});

	it('does not hide a reused exit-plan request behind an older occurrence', () => {
		const historical = new ExitPlanModeToolUseMessage(TS, 'plan-1', 'Historical plan.');
		const current: PendingPermissionRequest = {
			permissionOccurrenceId: 'current-occurrence',
			requestedTool: new ExitPlanModeToolUseMessage(TS, 'plan-1', 'Current plan.'),
			chatId: 'chat-1',
			receivedAt: new Date(TS),
		};

		expect(visiblePendingPermissionRequests(rows([historical]), [current])).toEqual([current]);
	});

	it('omits terminal and replayed pending permission ids', () => {
		const first = pendingPermission('perm-1');
		const replay = pendingPermission('perm-1');
		const second = pendingPermission('perm-2');
		const visibleRows = rows([
			new PermissionResolvedMessage(TS, 'perm-2', true),
		]);

		expect(visiblePendingPermissionRequests(visibleRows, [first, replay, second])).toEqual([first]);
	});

	it('does not let an old terminal suppress a distinct permission occurrence', () => {
		const terminal = new PermissionCancelledMessage(TS, 'old-occurrence', 'cancelled');
		const current = {
			...pendingPermission('current-occurrence'),
			control: {
				serverInstanceId: 'server-1',
				chatId: 'chat-1',
				runId: 'run-2',
				permissionOccurrenceId: 'current-occurrence',
			},
		};

		expect(visiblePendingPermissionRequests(rows([terminal]), [current])).toEqual([current]);
	});
});

describe('Garcon Script pairing', () => {
	const view = '3502b645-222b-49d2-ac39-1c91f9fb1174';
	const otherView = '8d4e1a52-3f0c-4f3e-9c2a-6b1d7e8f9a0b';
	const toolId = `garcon-script:${view}`;
	const binding = { chatId: 'chat-1', transcriptViewId: view };
	const scriptRows = (messages: ChatMessage[], idPrefix = view, firstOrdinal = 1) => messages.map((message, index) => ({
		kind: 'message' as const,
		id: `${idPrefix}:${firstOrdinal + index}`,
		ordinal: firstOrdinal + index,
		message,
	}));
	const use = (id = toolId, code = 'return 1') => new GarconScriptToolUseMessage(TS, id, { code }, 'ordinary');
	const result = (
		status: 'ok' | 'error' | 'unknown' = 'ok',
		requestOrdinal = 1,
		requestViewId = view,
		id = toolId,
	) => new ToolResultMessage(
		TS, id,
		{ type: 'garcon-script-result', requestViewId, requestOrdinal, status, returnKind: 'value', effectCount: 0 },
		status === 'error',
	);
	const update = (
		updateId = 'child:0',
		requestOrdinal = 1,
		requestViewId = view,
		id = toolId,
	) => new GarconScriptUpdateMessage(
		TS, id, updateId, 'child', 'error', 1, requestViewId, requestOrdinal, 'CHILD_INTERRUPTED',
	);
	const build = (messages: ChatMessage[], pairing = new ConversationToolPairing()) =>
		buildConversationFeedRenderModel(scriptRows(messages), pairing, binding);

	it.each(['ok', 'error', 'unknown'] as const)('suppresses paired %s results and updates from standalone rows', (status) => {
		const tool = use();
		const outcome = result(status);
		const model = build([tool, outcome]);
		expect(model.toolResultByUseRowId.get(`${view}:1`)).toBe(outcome);
		expect(model.toolResultRowIdByUseRowId.get(`${view}:1`)).toBe(`${view}:2`);
		const useItem = model.items.find((item) => item.kind === 'message' && item.id === `${view}:1`);
		const resultItem = model.items.find((item) => item.kind === 'message' && item.id === `${view}:2`);
		expect(useItem && conversationFeedItemLayout(useItem)).toBe('standard');
		expect(resultItem).toMatchObject({ pairedToolUse: tool });
		expect(resultItem && conversationFeedItemLayout(resultItem)).toBe('hidden');
	});

	it('binds updates independently and ignores duplicate deliveries', () => {
		const tool = use();
		const first = update('child:0');
		const second = update('watch:1');
		const pairing = new ConversationToolPairing();
		const pairs = pairing.append(scriptRows([tool, first]), binding);
		expect(pairs.scriptUpdatesByUseRowId.get(`${view}:1`)).toEqual([first]);
		expect(pairs.scriptUpdateRowIdsByUseRowId.get(`${view}:1`)).toEqual([`${view}:2`]);
		const duplicate = pairing.append([
			{ kind: 'message', id: `${view}:2`, ordinal: 2, message: first },
		], binding);
		expect(duplicate.scriptUpdatesByUseRowId.get(`${view}:1`)).toEqual([first]);
		const withSecond = pairing.append([
			{ kind: 'message', id: `${view}:3`, ordinal: 3, message: second },
		], binding);
		expect(withSecond.scriptUpdatesByUseRowId.get(`${view}:1`)).toEqual([first, second]);
		expect(withSecond.toolResultByUseRowId.has(`${view}:1`)).toBe(false);
		const model = build([tool, first]);
		const updateItem = model.items.find((item) => item.kind === 'message' && item.id === `${view}:2`);
		expect(updateItem).toMatchObject({ pairedToolUse: tool });
		expect(updateItem && conversationFeedItemLayout(updateItem)).toBe('hidden');
	});

	it('renders orphan script results and updates standalone until their request loads', () => {
		const orphanResult = result('error');
		const orphanUpdate = update();
		const model = build([orphanResult, orphanUpdate]);
		expect(model.toolResultByUseRowId.size).toBe(0);
		expect(model.scriptUpdatesByUseRowId.size).toBe(0);
		expect(model.items.map(conversationFeedItemLayout)).toEqual(['standard', 'standard']);
	});

	it('pairs same-view evidence by exact ID, type, ordinal, and view without parsing row IDs', () => {
		const tool = use();
		const outcome = result('ok', 7, view);
		const note = update('watch:1', 7, view);
		const model = buildConversationFeedRenderModel([
			{ kind: 'message', id: 'shared-request', ordinal: 7, message: tool },
			{ kind: 'message', id: 'shared-result', ordinal: 9, message: outcome },
			{ kind: 'message', id: 'shared-update', ordinal: 10, message: note },
		], new ConversationToolPairing(), binding);
		expect(model.toolResultByUseRowId.get('shared-request')).toBe(outcome);
		expect(model.toolResultRowIdByUseRowId.get('shared-request')).toBe('shared-result');
		expect(model.scriptUpdatesByUseRowId.get('shared-request')).toEqual([note]);
		expect(model.scriptUpdateRowIdsByUseRowId.get('shared-request')).toEqual(['shared-update']);
		expect(model.scriptRowAliasByRowId.get('shared-result')).toBe('shared-request');
		expect(model.scriptRowAliasByRowId.get('shared-update')).toBe('shared-request');
	});

	it('rejects cross-view and cross-chat script evidence', () => {
		const tool = use();
		const foreignResult = result('ok', 1, otherView);
		const foreignUpdate = update('child:0', 1, otherView);
		const model = build([tool, foreignResult, foreignUpdate]);
		expect(model.toolResultByUseRowId.size).toBe(0);
		expect(model.scriptUpdatesByUseRowId.size).toBe(0);
		const otherBindingModel = buildConversationFeedRenderModel(
			scriptRows([tool, result('ok', 1, view), update('child:0', 1, view)]),
			new ConversationToolPairing(),
			{ chatId: 'chat-1', transcriptViewId: otherView },
		);
		expect(otherBindingModel.toolResultByUseRowId.size).toBe(0);
		expect(otherBindingModel.scriptUpdatesByUseRowId.size).toBe(0);
		const wrongIdModel = build([tool, result('ok', 1, view, `garcon-script:${otherView}`)]);
		expect(wrongIdModel.toolResultByUseRowId.size).toBe(0);
	});

	it('rejects ordinal mismatches and accepts matching ordinals', () => {
		const tool = use();
		const mismatchedResult = result('ok', 1, view);
		const mismatchedUpdate = update('child:0', 1, view);
		const mismatchModel = buildConversationFeedRenderModel([
			{ kind: 'message', id: `${view}:4`, ordinal: 4, message: tool },
			{ kind: 'message', id: `${view}:5`, ordinal: 5, message: mismatchedResult },
			{ kind: 'message', id: `${view}:6`, ordinal: 6, message: mismatchedUpdate },
		], new ConversationToolPairing(), binding);
		expect(mismatchModel.toolResultByUseRowId.size).toBe(0);
		expect(mismatchModel.scriptUpdatesByUseRowId.size).toBe(0);
		const matchedResult = result('ok', 4, view);
		const matchedUpdate = update('watch:1', 4, view);
		const matchedModel = buildConversationFeedRenderModel([
			{ kind: 'message', id: `${view}:4`, ordinal: 4, message: tool },
			{ kind: 'message', id: `${view}:5`, ordinal: 5, message: matchedResult },
			{ kind: 'message', id: `${view}:6`, ordinal: 6, message: matchedUpdate },
		], new ConversationToolPairing(), binding);
		expect(matchedModel.toolResultByUseRowId.get(`${view}:4`)).toBe(matchedResult);
		expect(matchedModel.scriptUpdatesByUseRowId.get(`${view}:4`)).toEqual([matchedUpdate]);
	});

	it('rejects evidence across an agent switch and pairs only the new binding segment', () => {
		const tool = use();
		const outcome = result('ok', 1, view);
		const note = update('child:0', 1, view);
		const cleared = build([
			tool,
			new AgentSwitchMessage(TS, 'claude', 'codex'),
			outcome,
			note,
		]);
		expect(cleared.toolResultByUseRowId.size).toBe(0);
		expect(cleared.scriptUpdatesByUseRowId.size).toBe(0);
		const reboundTool = use(toolId, 'return 2');
		const reboundOutcome = result('ok', 4, view);
		const reboundUpdate = update('child:0', 4, view);
		const rebound = buildConversationFeedRenderModel([
			{ kind: 'message', id: `${view}:1`, ordinal: 1, message: tool },
			{ kind: 'message', id: `${view}:2`, ordinal: 2, message: new AgentSwitchMessage(TS, 'claude', 'codex') },
			{ kind: 'message', id: `${view}:4`, ordinal: 4, message: reboundTool },
			{ kind: 'message', id: `${view}:5`, ordinal: 5, message: reboundOutcome },
			{ kind: 'message', id: `${view}:6`, ordinal: 6, message: reboundUpdate },
		], new ConversationToolPairing(), binding);
		expect(rebound.toolResultByUseRowId.get(`${view}:4`)).toBe(reboundOutcome);
		expect(rebound.scriptUpdatesByUseRowId.get(`${view}:4`)).toEqual([reboundUpdate]);
		expect(rebound.toolResultByUseRowId.has(`${view}:1`)).toBe(false);
	});

	it('fences script matches at a supplied binding boundary ordinal', () => {
		const tool = use();
		const crossed = buildConversationFeedRenderModel(
			scriptRows([tool, result('ok', 1, view)]),
			new ConversationToolPairing(),
			{ ...binding, bindingStartOrdinal: 2 },
		);
		expect(crossed.toolResultByUseRowId.size).toBe(0);
		const sameSegment = buildConversationFeedRenderModel([
			{ kind: 'message', id: 'before-boundary', ordinal: 1, message: use(toolId, 'return 0') },
			{ kind: 'message', id: 'new-request', ordinal: 2, message: tool },
			{ kind: 'message', id: 'new-result', ordinal: 3, message: result('ok', 2, view) },
		], new ConversationToolPairing(), { ...binding, bindingStartOrdinal: 2 });
		expect(sameSegment.toolResultByUseRowId.get('new-request')).toBeDefined();
		expect(sameSegment.toolResultByUseRowId.has('before-boundary')).toBe(false);
	});

	it('keeps pairing state across appended batches for the same binding and resets on change', () => {
		const tool = use();
		const outcome = result('ok', 1, view);
		const note = update('child:0', 1, view);
		const pairing = new ConversationToolPairing();
		pairing.append(scriptRows([tool], view, 1), binding);
		const appended = pairing.append([
			{ kind: 'message', id: 'result-row', ordinal: 2, message: outcome },
			{ kind: 'message', id: 'update-row', ordinal: 3, message: note },
		], binding);
		expect(appended.toolResultByUseRowId.get(`${view}:1`)).toBe(outcome);
		expect(appended.scriptUpdatesByUseRowId.get(`${view}:1`)).toEqual([note]);
		const changedBinding = pairing.append([
			{ kind: 'message', id: 'other-result', ordinal: 4, message: outcome },
		], { chatId: 'chat-2', transcriptViewId: view });
		expect(changedBinding.toolResultByUseRowId.size).toBe(0);
		const missingOrdinal = buildConversationFeedRenderModel(
			[{ kind: 'message', id: 'unproven-request', message: tool },
				{ kind: 'message', id: 'unproven-result', ordinal: 2, message: outcome }],
			new ConversationToolPairing(),
			binding,
		);
		expect(missingOrdinal.toolResultByUseRowId.size).toBe(0);
	});

	it('filters orphan script evidence through the Garcon Script hide group only', () => {
		const tool = use();
		const model = build([tool, result('error'), update()]);
		const hiddenScripts = filterHiddenToolRenderItems(model.items, ['garcon-script-tool-use', 'garcon-script-update']);
		expect(hiddenScripts).toEqual([]);
		const bashMatcher = compileHiddenBashCommandPatterns([{ pattern: '.*', mode: 'regex' }]);
		expect(filterHiddenToolRenderItems(model.items, [], bashMatcher).length).toBeGreaterThanOrEqual(1);
		const hiddenBash = filterHiddenToolRenderItems(model.items, ['bash-tool-use'], bashMatcher);
		expect(hiddenBash.some((item) => item.kind === 'message'
			&& item.message instanceof ToolResultMessage
			&& item.message.content.type === 'garcon-script-result')).toBe(true);
	});
});
