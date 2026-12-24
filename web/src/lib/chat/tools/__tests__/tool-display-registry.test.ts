import { describe, expect, it } from 'vitest';
import { resolveDisplayRule } from '$lib/chat/tools/tool-display-policy.js';
import {
	TOOL_DISPLAY_REGISTRY,
	getToolDisplayDetails,
	getToolDisplayLabel,
} from '$lib/chat/tools/tool-display-registry.js';
import {
	AskUserQuestionToolUseMessage,
	ApplyPatchToolUseMessage,
	AmpFinderToolUseMessage,
	AmpOracleToolUseMessage,
	BashToolUseMessage,
	ClaudeMonitorToolUseMessage,
	ClaudeToolSearchToolUseMessage,
	FxShellToolUseMessage,
	FxMonitorToolUseMessage,
	FxSubagentToolUseMessage,
	FxVisionToolUseMessage,
	FxInstallSkillToolUseMessage,
	ExecToolUseMessage,
	CodexSubagentToolUseMessage,
	ExternalToolUseMessage,
	ExitPlanModeToolUseMessage,
	ListToolUseMessage,
	McpToolUseMessage,
	UnknownToolUseMessage,
} from '$shared/chat-types';

describe('TOOL_DISPLAY_REGISTRY', () => {
	it('contains a default entry', () => {
		expect(TOOL_DISPLAY_REGISTRY.default).toBeDefined();
		expect(TOOL_DISPLAY_REGISTRY.default.input.mode).toBe('collapsible');
	});

	it('contains entries for explicit tool-use message types', () => {
		const expected = [
			'bash-tool-use',
			'claude-tool-search-tool-use',
			'claude-monitor-tool-use',
			'fx-shell-tool-use',
			'fx-monitor-tool-use',
			'fx-subagent-tool-use',
			'fx-vision-tool-use',
			'fx-install-skill-tool-use',
			'exec-tool-use',
			'wait-tool-use',
			'read-tool-use',
			'list-tool-use',
			'edit-tool-use',
			'write-tool-use',
			'apply-patch-tool-use',
			'grep-tool-use',
			'glob-tool-use',
			'todo-write-tool-use',
			'todo-read-tool-use',
			'task-tool-use',
			'background-task-tool-use',
			'agent-message-tool-use',
			'codex-subagent-tool-use',
			'update-plan-tool-use',
			'write-stdin-tool-use',
			'enter-plan-mode-tool-use',
			'exit-plan-mode-tool-use',
			'ask-user-question-tool-use',
			'web-search-tool-use',
			'web-fetch-tool-use',
			'amp-finder-tool-use',
			'amp-oracle-tool-use',
			'amp-librarian-tool-use',
			'amp-skill-tool-use',
			'amp-mermaid-tool-use',
			'amp-handoff-tool-use',
			'amp-look-at-tool-use',
			'amp-find-thread-tool-use',
			'amp-read-thread-tool-use',
			'amp-task-list-tool-use',
			'external-tool-use',
			'mcp-tool-use',
			'request-permissions-tool-use',
			'unknown-tool-use',
			'default',
		];
		for (const type of expected) {
			expect(TOOL_DISPLAY_REGISTRY[type]).toBeDefined();
		}
	});

	it('displays task operations without claiming the target stopped or inventing output', () => {
		const { input, result } = TOOL_DISPLAY_REGISTRY['background-task-tool-use'];
		expect(input.getLabel?.({ action: 'stop' })).toBe('Request stop');
		expect(input.getValue?.({ action: 'send_input', taskId: 'job', input: 'ok\n' })).toBe('job\nInput: "ok\\n"');
		expect(result?.getContentProps?.({ content: {} })?.content).toBe('');
		expect(result?.getContentProps?.({ content: { raw: 'Task is running' } })?.content).toBe('Task is running');
	});

	it('uses canonical type keys for core tools', () => {
		expect(TOOL_DISPLAY_REGISTRY['bash-tool-use'].input.mode).toBe('inline');
		expect(TOOL_DISPLAY_REGISTRY['read-tool-use'].input.mode).toBe('inline');
		expect(TOOL_DISPLAY_REGISTRY['list-tool-use'].input.mode).toBe('inline');
		expect(TOOL_DISPLAY_REGISTRY['edit-tool-use'].input.mode).toBe('collapsible');
		expect(TOOL_DISPLAY_REGISTRY['wait-tool-use'].input.mode).toBe('hidden');
		expect(TOOL_DISPLAY_REGISTRY['wait-tool-use'].result).toEqual({ hidden: true });
		expect(TOOL_DISPLAY_REGISTRY['write-stdin-tool-use'].input.mode).toBe('hidden');
	});

	it('displays typed Claude discovery and full Monitor parameters without raw-name aliases', () => {
		const search = new ClaudeToolSearchToolUseMessage('', 'search', 'select:Monitor', 1);
		expect(getToolDisplayLabel(search)).toBe('ToolSearch');
		expect(TOOL_DISPLAY_REGISTRY[search.type].input.getValue?.(getToolDisplayDetails(search)))
			.toBe('select:Monitor');
		const monitor = new ClaudeMonitorToolUseMessage('', 'monitor', 'Synthetic watch', 300_000,
			'printf synthetic', 'ws://synthetic.invalid/events', ['synthetic-events'], true, ['synthetic.invalid']);
		expect(getToolDisplayLabel(monitor)).toBe('Monitor');
		const rule = TOOL_DISPLAY_REGISTRY[monitor.type];
		const props = rule.input.getContentProps?.(getToolDisplayDetails(monitor));
		expect(JSON.parse(String(props?.content))).toMatchObject({
			description: 'Synthetic watch', timeoutMs: 300_000, command: 'printf synthetic',
			webSocketUrl: 'ws://synthetic.invalid/events', webSocketProtocols: ['synthetic-events'],
			persistent: true, allowedDomains: ['synthetic.invalid'],
		});
	});

	it('displays every explicit fx variant by message type with its typed native fields', () => {
		const messages = [
			[new FxShellToolUseMessage('', 'shell', 'interact', 'shell-1', 'next\n', 250, false), 'Shell'],
			[new FxMonitorToolUseMessage('', 'monitor', 'start', 'printf watch', 'Synthetic watch'), 'Monitor'],
			[new FxSubagentToolUseMessage('', 'subagent', 'message', 'reviewer', undefined, 'Inspect'), 'Subagent'],
			[new FxVisionToolUseMessage('', 'vision', 'Compare images', [1, 2]), 'Vision'],
			[new FxInstallSkillToolUseMessage('', 'install', 'example/synthetic@skill'), 'Install skill'],
		] as const;
		for (const [message, label] of messages) {
			expect(getToolDisplayLabel(message)).toBe(label);
			const rule = TOOL_DISPLAY_REGISTRY[message.type];
			expect(rule.input).toMatchObject({ mode: 'collapsible', label, defaultOpen: false });
			const props = rule.input.getContentProps?.(getToolDisplayDetails(message));
			expect(props?.format).toBe('code');
			expect(JSON.parse(String(props?.content))).toMatchObject(
				JSON.parse(JSON.stringify(getToolDisplayDetails(message))),
			);
		}
	});

	it.each([
		['claude-monitor-tool-use', 'Monitor'],
		['external-tool-use', 'Tool'],
		['mcp-tool-use', 'MCP'],
	])('preserves JSON parameters and plain results for %s', (type, label) => {
		const rule = TOOL_DISPLAY_REGISTRY[type];
		const input = { description: 'Synthetic parameters', nested: { value: 1 } };
		expect(rule.input).toMatchObject({ mode: 'collapsible', label, defaultOpen: false });
		expect(rule.input.getContentProps?.(input))
			.toEqual({ content: JSON.stringify(input, null, 2), format: 'code' });
		expect(rule.result).toMatchObject({ mode: 'collapsible', defaultOpen: false });
		expect(rule.result?.getContentProps?.({ content: { raw: 'Synthetic result' } }))
			.toEqual({ content: 'Synthetic result', format: 'plain' });
	});

	it('renders unknown tool inputs as highlighted JSON', () => {
		const rule = TOOL_DISPLAY_REGISTRY['unknown-tool-use'];
		const message = new UnknownToolUseMessage('', 'unknown-1', 'custom_tool', {
			path: '/tmp/example',
		});

		expect(
			rule.input.getContentProps?.(message as unknown as Record<string, unknown>),
		).toMatchObject({
			format: 'code',
			language: 'json',
		});
	});

	it('renders Exec as always-visible wrapped code labeled by language with a special result', () => {
		const rule = TOOL_DISPLAY_REGISTRY['exec-tool-use'];
		expect(rule.input).toMatchObject({
			mode: 'inline',
			action: 'copyValue',
			style: 'terminal',
			wrapText: true,
		});
		const message = new ExecToolUseMessage('', 'exec-1', 'const value = 1;', 'javascript');
		const input = message as unknown as Record<string, unknown>;
		expect(rule.input.getLabel?.(input)).toBe('Exec javascript');
		expect(rule.input.getValue?.(input)).toBe('const value = 1;');
		expect(rule.input.getLanguage?.(input)).toBe('javascript');
		expect(rule.result).toEqual({ mode: 'special' });
	});

	it('uses canonical type keys for Amp-specific tools', () => {
		expect(TOOL_DISPLAY_REGISTRY['amp-finder-tool-use'].input.mode).toBe('inline');
		expect(TOOL_DISPLAY_REGISTRY['amp-oracle-tool-use'].input.mode).toBe('collapsible');
		expect(TOOL_DISPLAY_REGISTRY['amp-task-list-tool-use'].input.label).toBe('Tasks');
	});

	it('resolves known type keys directly', () => {
		const rule = resolveDisplayRule(TOOL_DISPLAY_REGISTRY, 'bash-tool-use');
		expect(rule).toBe(TOOL_DISPLAY_REGISTRY['bash-tool-use']);
	});

	it('falls back to default for an unknown type', () => {
		const rule = resolveDisplayRule(TOOL_DISPLAY_REGISTRY, 'future-tool-use');
		expect(rule).toBe(TOOL_DISPLAY_REGISTRY.default);
	});
});

describe('tool display helpers', () => {
	it('returns the display label for generic tool-use messages', () => {
		const label = getToolDisplayLabel(new BashToolUseMessage('', 'tool-1', 'ls -la'));
		expect(label).toBe('Bash');
	});

	it('returns the display label for list tool-use messages', () => {
		const label = getToolDisplayLabel(new ListToolUseMessage('', 'tool-list-1', '/tmp'));
		expect(label).toBe('List');
	});

	it('returns structured external and MCP labels from typed fields', () => {
		expect(getToolDisplayLabel(new ExternalToolUseMessage('', 'tool-1', 'search', {}, 'app'))).toBe(
			'app.search',
		);
		expect(getToolDisplayLabel(new McpToolUseMessage('', 'tool-2', 'github', 'list_prs', {}))).toBe(
			'github.list_prs',
		);
		expect(getToolDisplayLabel(new McpToolUseMessage('', 'tool-3', '', 'list_mcp_resources', {}))).toBe(
			'list_mcp_resources',
		);
	});

	it('returns the display label for Amp-specific tool-use messages', () => {
		const label = getToolDisplayLabel(new AmpFinderToolUseMessage('', 'tool-2', 'find auth'));
		expect(label).toBe('Finder');
	});

	it('returns the display label for Codex subagent tool-use messages', () => {
		const label = getToolDisplayLabel(
			new CodexSubagentToolUseMessage('', 'tool-codex-subagent', 'spawn_agent', {
				taskName: 'review-auth',
			}),
		);
		expect(label).toBe('Subagent');
	});

	it('returns the display label for generic ask-user-question messages', () => {
		const label = getToolDisplayLabel(
			new AskUserQuestionToolUseMessage('', 'tool-question', undefined, []),
		);
		expect(label).toBe('Question');
	});

	it('renders Codex subagent tool details from explicit fields', () => {
		const props = TOOL_DISPLAY_REGISTRY['codex-subagent-tool-use'].input.getContentProps?.(
			new CodexSubagentToolUseMessage('', 'tool-codex-subagent', 'followup_task', {
				target: '/root/review-auth',
				message: 'Please inspect converter.ts',
				items: [{ type: 'text', text: 'Focus on dynamicToolCall' }],
			}) as unknown as Record<string, unknown>,
		);
		expect(props).toEqual({
			content:
				'**Action:** Follow-up task\n\n**Target:** /root/review-auth\n\n**Message:** Please inspect converter.ts\n\n**Items:**\n- Focus on dynamicToolCall',
		});
	});

	it('renders terminal Codex subagent state details', () => {
		const props = TOOL_DISPLAY_REGISTRY['codex-subagent-tool-use'].input.getContentProps?.(
			new CodexSubagentToolUseMessage('', 'tool-codex-status', 'agent_status', {
				target: '/root/review-auth',
				agentStates: {
					'/root/review-auth': { status: 'errored', message: 'Process exited' },
				},
			}) as unknown as Record<string, unknown>,
		);
		expect(props).toEqual({
			content:
				'**Action:** Agent status\n\n**Target:** /root/review-auth\n\n**States:**\n- /root/review-auth: errored — Process exited',
		});
	});

	it('strips transport metadata from display details', () => {
		const details = getToolDisplayDetails(
			new AmpOracleToolUseMessage('', 'tool-3', 'Review auth', 'Focus on session invalidation', [
				'src/auth.ts',
			]),
		);
		expect(details).toEqual({
			task: 'Review auth',
			context: 'Focus on session invalidation',
			files: ['src/auth.ts'],
		});
	});

	it('preserves plan content in display details', () => {
		const details = getToolDisplayDetails(
			new ExitPlanModeToolUseMessage('', 'tool-4', 'Implement the change.'),
		);
		expect(details).toEqual({
			plan: 'Implement the change.',
		});
	});

	it('shows patch-only ApplyPatch messages as diffs', () => {
		const message = new ApplyPatchToolUseMessage(
			'',
			'tool-5',
			undefined,
			undefined,
			undefined,
			'*** Begin Patch',
		);
		const props = TOOL_DISPLAY_REGISTRY['apply-patch-tool-use'].input.getContentProps?.(
			message as unknown as Record<string, unknown>,
		);
		expect(props).toMatchObject({
			oldContent: '',
			newContent: '*** Begin Patch',
			badge: 'Patch',
		});
	});

	it('coerces todo-read results through the shared todo normalizer', () => {
		const getContentProps = TOOL_DISPLAY_REGISTRY['todo-read-tool-use'].result?.getContentProps;
		expect(getContentProps).toBeDefined();
		if (!getContentProps) throw new Error('todo-read result renderer missing');

		const props = getContentProps({
			content: {
				items: [
					{ text: 'review code', status: 'in-progress' },
					{ step: 'ship fix', completed: true },
					{ note: 'ignored' },
				],
			},
		});

		expect(props).toEqual({
			isResult: true,
			todos: [
				{ content: 'review code', status: 'in_progress' },
				{ content: 'ship fix', status: 'completed' },
			],
		});
	});
});
