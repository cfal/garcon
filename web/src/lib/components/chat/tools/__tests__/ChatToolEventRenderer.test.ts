import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { beforeAll, describe, expect, it, vi } from 'vitest';
import ChatToolEventRenderer from '../ChatToolEventRenderer.svelte';
import type { ConversationDisclosureStatePort } from '../../transcript/conversation-feed-item-state.svelte.js';
import {
	AgentMessageToolUseMessage,
	AntigravityEnterPlanModeToolUseMessage,
	AntigravityExitPlanModeToolUseMessage,
	AmpFinderToolUseMessage,
	AmpOracleToolUseMessage,
	AmpTaskListToolUseMessage,
	BashToolUseMessage,
	BackgroundTaskToolUseMessage,
	ClaudeMonitorToolUseMessage,
	ClaudeToolSearchToolUseMessage,
	CodexSubagentToolUseMessage,
	EditToolUseMessage,
	ExecToolUseMessage,
	FxShellToolUseMessage,
	FxMonitorToolUseMessage,
	FxSubagentToolUseMessage,
	FxVisionToolUseMessage,
	FxInstallSkillToolUseMessage,
	OpenCodeWaitToolUseMessage,
	OpenCodeCancelToolUseMessage,
	WaitToolUseMessage,
	ExitPlanModeToolUseMessage,
	ExternalToolUseMessage,
	GarconScriptToolUseMessage,
	GarconScriptUpdateMessage,
	GlobToolUseMessage,
	GrepToolUseMessage,
	PiToolSearchToolUseMessage,
	ReadToolUseMessage,
	ScheduleToolUseMessage,
	TodoReadToolUseMessage,
	UnknownToolUseMessage,
	UpdatePlanToolUseMessage,
	WebFetchToolUseMessage,
	WebSearchToolUseMessage,
	WriteStdinToolUseMessage,
	WriteToolUseMessage,
} from '$shared/chat-types';

beforeAll(async () => {
	const { highlightCodeFence } = await import('$lib/highlighting/code-fence-highlighter');
	await highlightCodeFence('{"ready": true}', 'json');
});

describe('ChatToolEventRenderer', () => {
	it('does not serialize a closed tool input until the reader opens it', async () => {
		const toJSON = vi.fn(() => ({ example: 1 }));
		render(ChatToolEventRenderer, {
			toolMessage: new ExternalToolUseMessage('', 'call', 'example', { toJSON }), mode: 'input',
		});
		expect(toJSON).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByRole('button'));
		expect(toJSON).toHaveBeenCalled();
	});

	it('keeps the wakeup prompt and cancellation condition behind a readable title', async () => {
		render(ChatToolEventRenderer, {
			toolMessage: new ScheduleToolUseMessage('', 'timer', {
				action: 'wakeup', delaySeconds: 240, prompt: 'Check progress', timerCondition: 'sender',
			}), mode: 'input',
		});
		expect(screen.queryByText(/Check progress/)).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: /Request wakeup in 4 minutes/ }));
		expect(screen.getByText(/Prompt: Check progress/).textContent).toContain('Cancel on message from: sender');
	});

	it('shows an unlimited cron request and both parts of its reported failure', () => {
		const toolMessage = new ScheduleToolUseMessage('', 'cron', {
			action: 'cron', expression: '0 9 * * *', prompt: 'Check', maxIterations: 0,
		});
		render(ChatToolEventRenderer, { toolMessage, mode: 'input', autoExpandTools: true });
		expect(screen.getByText(/Maximum iterations: unlimited/)).toBeTruthy();
		render(ChatToolEventRenderer, { toolMessage, mode: 'result', autoExpandTools: true,
			toolResult: { isError: true, content: { status: 'failed', raw: 'Could not save this schedule', rawOutput: { attempts: 1 } } } });
		expect(screen.getByText(/Could not save this schedule/).textContent).toContain('"attempts": 1');
	});

	it('shows a stop-loop request without an empty disclosure and keeps actual result metadata', () => {
		const toolMessage = new ScheduleToolUseMessage('', 'stop', { action: 'stop-loop' });
		render(ChatToolEventRenderer, { toolMessage, mode: 'input' });
		expect(screen.getByText('Stop loop wakeups')).toBeTruthy();
		expect(screen.queryByRole('button')).toBeNull();
		render(ChatToolEventRenderer, {
			toolMessage, mode: 'result', autoExpandTools: true,
			toolResult: { content: { raw: 'Stopped', toolUseResult: { cancelledWakeups: 0 } } },
		});
		expect(screen.getByText(/Stopped/).textContent).toContain('"cancelledWakeups": 0');
	});
	it.each([{ items: [] }, { raw: '  ' }, { items: [{ type: 'text', text: '' }] }])('shows structured schedule metadata without the empty envelope %j', body => {
		const toolUseResult = { cancelledWakeups: 0 };
		render(ChatToolEventRenderer, {
			toolMessage: new ScheduleToolUseMessage('', 'stop', { action: 'stop-loop' }), mode: 'result', autoExpandTools: true,
			toolResult: { content: { ...body, toolUseResult } },
		});
		expect(screen.getByText(/cancelledWakeups/).textContent).toBe(JSON.stringify(toolUseResult, null, 2));
	});

	it('keeps mixed schedule result blocks inspectable alongside the native metadata', () => {
		const items = [{ type: 'text', text: 'Listed' }, { type: 'image', source: { type: 'base64', media_type: 'image/png', data: 'AA==' } }];
		render(ChatToolEventRenderer, { toolMessage: new ScheduleToolUseMessage('', 'list', { action: 'list' }),
			mode: 'result', autoExpandTools: true, toolResult: { content: { items, toolUseResult: { count: 1 } } } });
		const body = screen.getByText(/Listed/).textContent;
		expect(body).toContain(JSON.stringify({ items }, null, 2));
		expect(body).toContain('"count": 1');
	});

	it('expands the reason for an Antigravity plan and renders the exit plan as Markdown', async () => {
		render(ChatToolEventRenderer, {
			toolMessage: new AntigravityEnterPlanModeToolUseMessage('', 'enter', 'Check layout'), mode: 'input',
		});
		expect(screen.queryByText('Check layout')).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: /Enter plan mode/i }));
		expect(screen.getByText('Check layout')).toBeTruthy();
		render(ChatToolEventRenderer, {
			toolMessage: new AntigravityExitPlanModeToolUseMessage('', 'exit', '## Layout changes'), mode: 'input',
		});
		expect(await screen.findByRole('heading', { name: 'Layout changes' })).toBeTruthy();
	});

	it.each([new AntigravityEnterPlanModeToolUseMessage('', 'enter', ' \n'), new AntigravityExitPlanModeToolUseMessage('', 'exit', '')])(
		'keeps a blank informational plan transition inline: $type', toolMessage => {
			const { container } = render(ChatToolEventRenderer, { toolMessage, mode: 'input', autoExpandTools: true });
			expect(container.textContent?.trim()).toBeTruthy();
			expect(container.querySelector('button')).toBeNull();
		});

	it.each([false, true])('keeps structured schedule evidence in both success and failure disclosures (%s)', isError => {
		const items = [{ type: 'text', text: 'Listed' }];
		const content = { items, count: 0, toolUseResult: { jobs: [] } };
		render(ChatToolEventRenderer, { toolMessage: new ScheduleToolUseMessage('', 'list', { action: 'list' }),
			mode: 'result', autoExpandTools: true, toolResult: { content, isError } });
		const shown = screen.getByText(/Listed/).textContent;
		expect(shown).toContain('"count": 0');
		expect(shown).toContain('"jobs": []');
	});

	it('shows ordered terminal schedule blocks and metadata together', () => {
		const items = [{ type: 'content', content: { type: 'text', text: 'Checking' } },
			{ type: 'content', content: { type: 'image', data: 'AA==', mimeType: 'image/png' } },
			{ type: 'content', content: { type: 'text', text: 'Operation refused' } }];
		render(ChatToolEventRenderer, { toolMessage: new ScheduleToolUseMessage('', 'list', { action: 'list' }),
			mode: 'result', autoExpandTools: true, toolResult: { content: { status: 'failed', items, rawOutput: { attempts: 1 } }, isError: true } });
		const shown = screen.getByText(/Operation refused/).textContent!;
		expect(JSON.parse(shown)).toMatchObject({ items, rawOutput: { attempts: 1 } });
	});

	it.each([
		[new ExternalToolUseMessage('', 'raw', 'schedule', { future: true }, 'antigravity'),
			{ raw: 'Terminal diagnostic', rawOutput: { attempts: 1 } }, 'Terminal diagnostic', '"attempts": 1'],
		[new UnknownToolUseMessage('', 'raw', 'ScheduleWakeup', { stop: true, reason: 'Complete' }),
			{ raw: 'Stopped', toolUseResult: { cancelledWakeups: 0 } }, 'Stopped', '"cancelledWakeups": 0'],
		[new ScheduleToolUseMessage('', 'list', { action: 'list' }),
			{ raw: 'Listed', status: 'partial' }, 'Listed', '"status": "partial"'],
	] as const)('keeps companion fields in the visible report for $0.type', (toolMessage, content, text, detail) => {
		render(ChatToolEventRenderer, { toolMessage, mode: 'result', autoExpandTools: true, toolResult: { content } });
		expect(screen.getByText(new RegExp(text)).textContent).toContain(detail);
	});
	it('shows a stop request and target without a blank disclosure for an empty success', () => {
		const toolMessage = new BackgroundTaskToolUseMessage('', 'stop', 'stop', 'job-1');
		render(ChatToolEventRenderer, { toolMessage, mode: 'input' });
		expect(screen.getByText('Request stop')).toBeTruthy();
		expect(screen.getByText('job-1')).toBeTruthy();
		const { container } = render(ChatToolEventRenderer, { toolMessage, mode: 'result', toolResult: { content: {}, isError: false } });
		expect(container.textContent?.trim()).toBe('');
		expect(container.querySelector('button')).toBeNull();
	});
	it('renders the destination and literal body of an agent message', () => {
		const toolMessage = new AgentMessageToolUseMessage('', 'send', 'agent-2', '<b>unformatted</b>');
		render(ChatToolEventRenderer, { toolMessage, mode: 'input', autoExpandTools: true });
		expect(screen.getByText('Message to agent-2')).toBeTruthy();
		expect(screen.getByText('<b>unformatted</b>')).toBeTruthy();
	});

	it.each(['', '\n', '  '])('makes literal task input %j visible', (input) => {
		const toolMessage = new BackgroundTaskToolUseMessage('', 'stdin', 'send_input', 'job', input);
		const { container } = render(ChatToolEventRenderer, { toolMessage, mode: 'input' });
		expect(container.textContent).toContain(`Input: ${JSON.stringify(input)}`);
	});

	it('shows the supplied plan result instead of replacing it with an acknowledgment', () => {
		render(ChatToolEventRenderer, { toolMessage: new UpdatePlanToolUseMessage('', 'plan', []), mode: 'result',
			autoExpandTools: true, toolResult: { content: { raw: 'Only one change was accepted' }, isError: false } });
		expect(screen.getByText('Only one change was accepted')).toBeTruthy();
	});

	it.each([
		new ExternalToolUseMessage('', 'old', 'custom', {}),
		new UpdatePlanToolUseMessage('', 'plan', []),
		new TodoReadToolUseMessage('', 'ack'),
	])('omits the result disclosure for an empty successful $type', (toolMessage) => {
		const { container } = render(ChatToolEventRenderer, {
			toolMessage, mode: 'result', toolResult: { content: {}, isError: false },
		});
		expect(container.childElementCount).toBe(0);
	});

	it('renders a reported empty TodoRead list as a result', () => {
		render(ChatToolEventRenderer, { toolMessage: new TodoReadToolUseMessage('', 'list'), mode: 'result',
			autoExpandTools: true, toolResult: { content: { items: [] } } });
		expect(screen.getByText('No items')).toBeTruthy();
	});

	it('prefers the primary failure diagnostic over supplementary progress blocks', () => {
		render(ChatToolEventRenderer, { toolMessage: new AgentMessageToolUseMessage('', 'send', 'peer', 'Hello'), mode: 'result',
			autoExpandTools: true, toolResult: { content: { raw: 'Operation refused', items: [{ type: 'text', text: 'In progress' }] }, isError: true } });
		expect(screen.getByText('Operation refused')).toBeTruthy();
	});

	it('shows the reported cancellation alongside retained progress', () => {
		render(ChatToolEventRenderer, { toolMessage: new AgentMessageToolUseMessage('', 'send', 'peer', 'Hello'), mode: 'result',
			autoExpandTools: true, toolResult: { content: { status: 'cancelled', raw: 'Sending' }, isError: true } });
		expect(screen.getByText(/Error: cancelled/)).toBeTruthy();
		expect(screen.getByText('Sending')).toBeTruthy();
	});

	it('shows the structured plan result even when the provider also reports text', () => {
		render(ChatToolEventRenderer, { toolMessage: new UpdatePlanToolUseMessage('', 'plan', []), mode: 'result',
			autoExpandTools: true, toolResult: { content: { raw: 'Plan submitted', rawOutput: { updated: 1, ignored: 2 } }, isError: false } });
		expect(screen.getByText(/Plan submitted.*"ignored": 2/s)).toBeTruthy();
	});

	it('shows a structured failure instead of supplementary progress', () => {
		render(ChatToolEventRenderer, { toolMessage: new AgentMessageToolUseMessage('', 'send', 'peer', 'Hello'), mode: 'result',
			autoExpandTools: true, toolResult: { content: { rawOutput: { reason: 'Operation refused' }, items: [{ type: 'text', text: 'Sending' }] }, isError: true } });
		expect(screen.getByText(/Operation refused/)).toBeTruthy();
		expect(screen.queryByText(/Sending/)).toBeNull();
	});

	it('renders nested output as literal text once, with its metadata', () => {
		const output = '  First line\nSecond line\n';
		const { container } = render(ChatToolEventRenderer, { toolMessage: new AgentMessageToolUseMessage('', 'send', 'peer', 'Hi'),
			mode: 'result', autoExpandTools: true, toolResult: { content: { rawOutput: { output, attempt: 2 } }, isError: false } });
		expect(container.textContent).toContain(output);
		expect(container.textContent).toContain('"attempt": 2');
		expect(container.textContent?.split('First line')).toHaveLength(2);
	});

	it('shows the diagnostic without a blank output prefix', () => {
		const output = ' \t\n'.repeat(1000);
		render(ChatToolEventRenderer, { toolMessage: new BackgroundTaskToolUseMessage('', 'task', 'list'), mode: 'result',
			autoExpandTools: true, toolResult: { content: { status: 'failed', rawOutput: { output, error: 'Operation refused' } }, isError: true } });
		expect(screen.getByText(/"error": "Operation refused"/).textContent).toBe('{\n  "error": "Operation refused"\n}');
	});

	it('renders distinct outcomes for plan steps with the same title', () => {
		const toolMessage = new UpdatePlanToolUseMessage('', 'plan', [
			{ content: 'Check', status: 'failed' }, { content: 'Check', status: 'skipped' },
		]);
		render(ChatToolEventRenderer, { toolMessage, mode: 'input', autoExpandTools: true });
		expect(screen.getByText('Failed: Check')).toBeTruthy();
		expect(screen.getByText('Skipped: Check')).toBeTruthy();
	});
	it('scopes plain tool results independently of commands', () => {
		const toolMessage = new WebSearchToolUseMessage('', 'plain-output', 'Synthetic search');
		render(ChatToolEventRenderer, {
			toolMessage,
			mode: 'result',
			toolResult: { content: { raw: 'Synthetic plain output' } },
			autoExpandTools: true,
		});
		const output = screen.getByText('Synthetic plain output');
		expect(output.classList.contains('typography-chat-output')).toBe(true);
		expect(output.classList.contains('typography-chat-code')).toBe(false);
	});
	it.each([
		new BashToolUseMessage('', 'invalid-bash', ''),
		new ReadToolUseMessage('', 'invalid-read', ''),
		new WriteToolUseMessage('', 'invalid-write', ''),
		new EditToolUseMessage('', 'invalid-edit', ''),
		new ExecToolUseMessage('', 'invalid-codemode', '', 'javascript'),
		new ExecToolUseMessage('', 'invalid-powershell', '', 'powershell'),
	])('renders a rejected $type with empty arguments through its canonical renderer', (toolMessage) => {
		const onFileOpen = vi.fn();
		const { container } = render(ChatToolEventRenderer, { toolMessage, mode: 'input', onFileOpen });
		expect(screen.queryByText('Tool')).toBeNull();
		if (toolMessage.type === 'bash-tool-use') {
			expect(container.querySelector('code')?.textContent?.trim()).toBe('$');
		} else if (toolMessage.type === 'exec-tool-use') {
			expect(screen.getByText(`Exec ${toolMessage.language}`)).toBeTruthy();
		} else {
			const label = toolMessage.type === 'read-tool-use' ? 'Read' : toolMessage.type === 'edit-tool-use' ? 'Edit' : 'Write';
			expect(screen.getByText(label)).toBeTruthy();
		}
		if (toolMessage.type === 'read-tool-use') expect(screen.queryByRole('button')).toBeNull();
		expect(onFileOpen).not.toHaveBeenCalled();
	});

	it.each([
		new BashToolUseMessage('', 'invalid-bash', ''),
		new ClaudeToolSearchToolUseMessage('', 'invalid-search', ''),
		new ClaudeMonitorToolUseMessage('', 'invalid-monitor', ''),
		new FxShellToolUseMessage('', 'fx-shell-no-session', 'stop', ''),
		new FxMonitorToolUseMessage('', 'fx-monitor-start', 'start'),
		new FxMonitorToolUseMessage('', 'fx-monitor-stop', 'stop'),
		new FxSubagentToolUseMessage('', 'fx-missing-agent', 'message', undefined, undefined, 'Inspect'),
		new FxSubagentToolUseMessage('', 'fx-missing-message', 'message', 'reviewer'),
		new FxSubagentToolUseMessage('', 'fx-subagent-stop', 'stop'),
		new FxSubagentToolUseMessage('', 'fx-subagent-approve', 'approve'),
		new FxSubagentToolUseMessage('', 'fx-subagent-deny', 'deny'),
		new FxSubagentToolUseMessage('', 'fx-subagent-close', 'close', undefined, []),
		new FxVisionToolUseMessage('', 'fx-vision-no-images', 'Read caption', [], []),
		new FxVisionToolUseMessage('', 'fx-vision-no-focus', '', [1]),
		new FxInstallSkillToolUseMessage('', 'fx-install-no-source', ''),
		new GlobToolUseMessage('', 'invalid-glob', ''),
		new GrepToolUseMessage('', 'invalid-grep', ''),
		new WebFetchToolUseMessage('', 'invalid-fetch', ''),
		new WebSearchToolUseMessage('', 'missing-query', ''),
		new UpdatePlanToolUseMessage('', 'invalid-plan', [{ content: 'Check', status: 'pending' }]),
		new BackgroundTaskToolUseMessage('', 'missing-task', 'status', 'job-1'),
		new AgentMessageToolUseMessage('', 'failed-send', 'agent-2', 'Hello'),
		new ReadToolUseMessage('', 'invalid-read', ''),
		new WriteToolUseMessage('', 'invalid-write', ''),
		new EditToolUseMessage('', 'invalid-edit', ''),
		new ExecToolUseMessage('', 'invalid-codemode', '', 'javascript'),
		new ExecToolUseMessage('', 'invalid-powershell', '', 'powershell'),
	])('renders the actual failure for $type instead of its success presentation', (toolMessage) => {
		const diagnostic = 'Invalid arguments for tool "synthetic"\nReceived arguments:\n{"invalid":.5}';
		const { container } = render(ChatToolEventRenderer, {
			toolMessage, mode: 'result',
			toolResult: { content: { items: [{ type: 'content', content: { type: 'text', text: diagnostic } }] }, isError: true },
			autoExpandTools: true,
		});
		expect(screen.getByText('Error')).toBeTruthy();
		expect(container.querySelector('.whitespace-pre-wrap')?.textContent?.trim()).toBe(diagnostic);
	});

	it('uses distinct disclosure targets for simultaneously mounted input and failed result', () => {
		const toolMessage = new WriteToolUseMessage('', 'invalid-write', '', '');
		const input = render(ChatToolEventRenderer, { toolMessage, mode: 'input', autoExpandTools: true });
		const result = render(ChatToolEventRenderer, {
			toolMessage, mode: 'result', autoExpandTools: true,
			toolResult: { content: { raw: 'Invalid arguments' }, isError: true },
			resultAnchorId: 'tool-result-view:2',
		});
		const inputTarget = input.container.querySelector('[aria-controls]')?.getAttribute('aria-controls');
		const resultTarget = result.container.querySelector('[aria-controls]')?.getAttribute('aria-controls');
		expect(inputTarget).toBeTruthy();
		expect(resultTarget).toBeTruthy();
		expect(inputTarget).not.toBe(resultTarget);
		expect(document.getElementById(inputTarget!)).toBeTruthy();
		expect(document.getElementById(resultTarget!)).toBeTruthy();
	});

	it('keeps rejected empty calls collapsed unless tools auto-expand', () => {
		render(ChatToolEventRenderer, {
			toolMessage: new BashToolUseMessage('', 'invalid', ''), mode: 'result',
			toolResult: { content: { raw: 'Invalid arguments' }, isError: true },
		});
		expect(screen.getByText('Error')).toBeTruthy();
		expect(screen.queryByText('Invalid arguments')).toBeNull();
	});

	it('renders Pi tool discovery through its explicit message contract', () => {
		render(ChatToolEventRenderer, {
			toolMessage: new PiToolSearchToolUseMessage('', 'search', 'issue tools', 3),
			mode: 'input',
		});
		expect(screen.getByText('ToolSearch')).toBeTruthy();
		expect(screen.getByText('issue tools')).toBeTruthy();
	});

	it('renders Claude discovery and its structured reference result', () => {
		const toolMessage = new ClaudeToolSearchToolUseMessage('', 'search', 'select:Monitor', 1);
		render(ChatToolEventRenderer, { toolMessage, mode: 'input' });
		expect(screen.getByText('ToolSearch')).toBeTruthy();
		expect(screen.getByText('select:Monitor')).toBeTruthy();
		const result = render(ChatToolEventRenderer, {
			toolMessage, mode: 'result', autoExpandTools: true,
			toolResult: { content: { items: [{ type: 'tool_reference', tool_name: 'Monitor' }] }, isError: false },
		});
		expect(result.container.textContent).toContain('Monitor');
	});

	it('discloses full typed Monitor command and socket parameters', async () => {
		const { container } = render(ChatToolEventRenderer, {
			toolMessage: new ClaudeMonitorToolUseMessage('', 'monitor', 'Synthetic watch', 300_000,
				'printf synthetic', 'ws://synthetic.invalid/events', ['synthetic-events'], true, ['synthetic.invalid']),
			mode: 'input',
		});
		expect(screen.getByText('Monitor')).toBeTruthy();
		expect(container.textContent).not.toContain('printf synthetic');
		await fireEvent.click(screen.getByRole('button'));
		await waitFor(() => expect(container.textContent).toContain('printf synthetic'));
		expect(container.textContent).toContain('Synthetic watch');
		expect(container.textContent).toContain('300000');
		expect(container.textContent).toContain('ws://synthetic.invalid/events');
		expect(container.textContent).toContain('synthetic-events');
		expect(container.textContent).toContain('"persistent": true');
		expect(container.textContent).toContain('synthetic.invalid');
	});

	it.each([
		[new FxShellToolUseMessage('', 'fx-shell', 'stop', 'shell-1', undefined, undefined, true), 'Shell', 'shell-1'],
		[new FxMonitorToolUseMessage('', 'fx-monitor', 'start', 'printf watch', 'Synthetic watch'), 'Monitor', 'Synthetic watch'],
		[new FxSubagentToolUseMessage('', 'fx-subagent', 'message', 'reviewer', undefined, 'Inspect'), 'Subagent', 'reviewer'],
		[new FxVisionToolUseMessage('', 'fx-vision', 'Compare images', [1, 2]), 'Vision', 'Compare images'],
		[new FxInstallSkillToolUseMessage('', 'fx-install', 'example/synthetic@skill'), 'Install skill', 'example/synthetic@skill'],
	] as const)('renders %s through its explicit typed fx contract', (toolMessage, label, value) => {
		const { container } = render(ChatToolEventRenderer, {
			toolMessage, mode: 'input', autoExpandTools: true,
		});
		expect(screen.getByText(label)).toBeTruthy();
		expect(container.textContent).toContain(value);
	});

	it('keeps Edit collapsed when autoExpandTools is disabled and defaultOpen is false', () => {
		render(ChatToolEventRenderer, {
			toolMessage: new EditToolUseMessage(
				'',
				'tool-1',
				'/tmp/example.ts',
				'const a = 1;',
				'const a = 2;',
			),
			mode: 'input',
			autoExpandTools: false,
		});

		expect(screen.queryByText('const a = 2;')).toBeNull();
	});

	it('opens tools with defaultOpen=true when autoExpandTools is disabled', () => {
		render(ChatToolEventRenderer, {
			toolMessage: new ExitPlanModeToolUseMessage('', 'tool-2', 'Implement the change.'),
			mode: 'input',
			autoExpandTools: false,
		});

		expect(screen.getByText('Implement the change.')).toBeTruthy();
	});

	it('passes rich markdown file link hrefs to the file-open callback', async () => {
		const onFileOpen = vi.fn();
		render(ChatToolEventRenderer, {
			toolMessage: new ExitPlanModeToolUseMessage(
				'',
				'tool-rich-link',
				'Open [readme](/workspace/other/README.md)',
			),
			mode: 'input',
			autoExpandTools: false,
			onFileOpen,
			projectBasePath: '/workspace',
			chatProjectPath: '/workspace/current',
		});

		await fireEvent.click(screen.getByRole('link', { name: 'readme' }));

		expect(onFileOpen).toHaveBeenCalledWith('/workspace/other/README.md');
	});

	it('only activates file URLs in rich tool text when file opening is available', async () => {
		const { rerender } = render(ChatToolEventRenderer, {
			toolMessage: new ExitPlanModeToolUseMessage(
				'',
				'tool-file-url',
				'[report](file:///workspace/report.md)',
			),
			mode: 'input',
			projectBasePath: '/workspace',
		});
		expect(screen.getByText('report').closest('a[href], button')).toBeNull();

		const onFileOpen = vi.fn();
		await rerender({ onFileOpen });
		await fireEvent.click(screen.getByRole('button', { name: 'report' }));
		expect(onFileOpen).toHaveBeenCalledExactlyOnceWith('/workspace/report.md');
	});

	it('resolves explicit chat links without autolinking bare IDs in rich tool text', () => {
		const chatId = '1788592720180699';
		const { container } = render(ChatToolEventRenderer, {
			toolMessage: new ExitPlanModeToolUseMessage(
				'',
				'tool-chat-link',
				`${chatId} [Open target](/chat/${chatId})`,
			),
			mode: 'input',
			resolveChatReference: () => ({ title: 'Target chat', isCurrent: false }),
		});

		expect(screen.getByRole('link', { name: 'Open target' })).toBeTruthy();
		expect(container.querySelectorAll('[data-chat-reference-id]')).toHaveLength(1);
	});

	it('forces Edit open when autoExpandTools is enabled even with defaultOpen=false', () => {
		render(ChatToolEventRenderer, {
			toolMessage: new EditToolUseMessage(
				'',
				'tool-3',
				'/tmp/example.ts',
				'const a = 1;',
				'const a = 2;',
			),
			mode: 'input',
			autoExpandTools: true,
		});

		expect(screen.getByText('const a = 2;')).toBeTruthy();
	});

	it('elides an expanded Edit whose diff exceeds the work budget', () => {
		const oldContent = Array.from({ length: 501 }, (_, index) => `old-${index}`).join('\n');
		const newContent = Array.from({ length: 501 }, (_, index) => `new-${index}`).join('\n');
		render(ChatToolEventRenderer, {
			toolMessage: new EditToolUseMessage(
				'',
				'tool-large-diff',
				'/tmp/example.ts',
				oldContent,
				newContent,
			),
			mode: 'input',
			autoExpandTools: true,
		});

		expect(screen.getByText('Changes are too large to render inline.')).toBeTruthy();
		expect(screen.queryByText('old-500')).toBeNull();
	});

	it('delegates controlled disclosure changes to the virtual row owner', async () => {
		const disclosureState = {
			open: vi.fn(() => true),
			setOpen: vi.fn(),
		} satisfies ConversationDisclosureStatePort;
		render(ChatToolEventRenderer, {
			toolMessage: new EditToolUseMessage(
				'',
				'tool-controlled',
				'/tmp/example.ts',
				'const a = 1;',
				'const a = 2;',
			),
			mode: 'input',
			disclosureState,
		});

		const trigger = screen.getByRole('button', { name: /example\.ts/i });
		expect(trigger.getAttribute('aria-expanded')).toBe('true');
		await fireEvent.click(trigger);
		expect(disclosureState.setOpen).toHaveBeenCalledWith(
			'tool-input',
			'tool-controlled',
			false,
			false,
		);
	});

	it('exposes separate file-open and disclosure buttons for Edit', async () => {
		const onFileOpen = vi.fn();
		render(ChatToolEventRenderer, {
			toolMessage: new EditToolUseMessage(
				'',
				'tool-accessible',
				'/tmp/example.ts',
				'const a = 1;',
				'const a = 2;',
			),
			mode: 'input',
			onFileOpen,
		});

		const fileButton = screen.getByRole('button', { name: 'example.ts' });
		const disclosureButton = screen.getByRole('button', { name: 'Expand' });
		expect(disclosureButton.tabIndex).toBe(0);
		expect(disclosureButton.getAttribute('aria-expanded')).toBe('false');
		expect(disclosureButton.getAttribute('aria-controls')).toBe('tool-body-tool-input-tool-accessible');
		expect(disclosureButton.querySelector('button')).toBeNull();

		await fireEvent.click(fileButton);
		expect(onFileOpen).toHaveBeenCalledWith('/tmp/example.ts', {
			old_string: 'const a = 1;',
			new_string: 'const a = 2;',
		});
		expect(screen.queryByText('const a = 2;')).toBeNull();

		await fireEvent.click(disclosureButton);
		expect(screen.getByText('const a = 2;')).toBeTruthy();
		expect(disclosureButton.getAttribute('aria-expanded')).toBe('true');
	});

	it('reserves no header gap or body slot while an Edit row is collapsed', async () => {
		render(ChatToolEventRenderer, {
			toolMessage: new EditToolUseMessage(
				'',
				'tool-collapsed-gap',
				'/tmp/example.ts',
				'const a = 1;',
				'const a = 2;',
			),
			mode: 'input',
			onFileOpen: () => {},
		});

		const disclosureButton = screen.getByRole('button', { name: 'Expand' });
		const card = disclosureButton.closest('article');
		expect(card).toBeTruthy();
		expect(disclosureButton.closest('div.mb-2')).toBeNull();
		expect(card!.querySelector('#tool-body-tool-input-tool-collapsed-gap')).toBeNull();

		await fireEvent.click(disclosureButton);
		expect(disclosureButton.closest('div.mb-2')).toBeTruthy();
		expect(screen.getByText('const a = 2;')).toBeTruthy();
	});

	it('spans the whole header row with the disclosure toggle while the title keeps its own action', () => {
		render(ChatToolEventRenderer, {
			toolMessage: new EditToolUseMessage(
				'',
				'tool-row-click',
				'/tmp/example.ts',
				'const a = 1;',
				'const a = 2;',
			),
			mode: 'input',
			onFileOpen: () => {},
		});

		const rowToggle = screen.getByRole('button', { name: 'Expand' });
		expect(rowToggle.className).toContain('absolute inset-0');
		expect(screen.getByText('Edit').className).toContain('pointer-events-none');
		expect(screen.getByRole('button', { name: 'example.ts' }).className).not.toContain(
			'absolute inset-0',
		);
	});

	it('renders streaming Edit without diff as non-expandable single row', () => {
		const onFileOpen = () => {};
		render(ChatToolEventRenderer, {
			toolMessage: new EditToolUseMessage('', 'tool-4', undefined, undefined, undefined, [
				{ path: '/tmp/ChatEventCard.svelte', kind: 'update' },
			]),
			mode: 'input',
			onFileOpen,
		});

		expect(screen.getByRole('button', { name: 'ChatEventCard.svelte' })).toBeTruthy();
		expect(screen.queryByText('Changed files')).toBeNull();
	});

	it('renders Grep input without jump-to-results affordance', () => {
		render(ChatToolEventRenderer, {
			toolMessage: new GrepToolUseMessage(
				'',
				'tool-5',
				'border-dotted',
				'/tmp/ChatEventCard.svelte',
			),
			mode: 'input',
		});

		expect(screen.getByText('Pattern: border-dotted')).toBeTruthy();
		expect(screen.queryByLabelText('Jump to results')).toBeNull();
	});

	it('renders WebFetch as url + instruction details without jump affordance', () => {
		render(ChatToolEventRenderer, {
			toolMessage: new WebFetchToolUseMessage(
				'',
				'tool-6',
				'https://example.com/spec',
				'Extract the API version.',
			),
			mode: 'input',
		});

		expect(screen.getByText('WebFetch')).toBeTruthy();
		expect(screen.getByText('https://example.com/spec')).toBeTruthy();
		expect(screen.getByText('Instruction: Extract the API version.')).toBeTruthy();
		expect(screen.queryByLabelText('Jump to results')).toBeNull();
	});

	it('renders AmpFinder as a typed inline search event', () => {
		render(ChatToolEventRenderer, {
			toolMessage: new AmpFinderToolUseMessage('', 'tool-finder-1', 'find auth handlers'),
			mode: 'input',
		});

		expect(screen.getByText('Search')).toBeTruthy();
		expect(screen.getByText('find auth handlers')).toBeTruthy();
	});

	it('renders AmpOracle as a typed collapsible event', () => {
		render(ChatToolEventRenderer, {
			toolMessage: new AmpOracleToolUseMessage(
				'',
				'tool-oracle-1',
				'Review auth flow',
				'Focus on websocket permissions',
				['src/auth.ts'],
			),
			mode: 'input',
			autoExpandTools: true,
		});

		expect(screen.getByText('Task:')).toBeTruthy();
		expect(screen.getByText('Review auth flow')).toBeTruthy();
		expect(screen.getByText('Context:')).toBeTruthy();
	});

	it('renders AmpTaskList using its typed task summary', () => {
		render(ChatToolEventRenderer, {
			toolMessage: new AmpTaskListToolUseMessage(
				'',
				'tool-task-list-1',
				'update',
				'42',
				'Ship implementation',
				'done',
			),
			mode: 'input',
		});

		expect(screen.getByText('Tasks')).toBeTruthy();
		expect(screen.getByText('updating #42')).toBeTruthy();
	});

	it('renders Codex subagent tools as typed collapsible events', () => {
		const { container } = render(ChatToolEventRenderer, {
			toolMessage: new CodexSubagentToolUseMessage('', 'tool-codex-subagent-1', 'spawn_agent', {
				taskName: 'review-auth',
				message: 'Review auth boundaries',
				model: 'gpt-5.5',
			}),
			mode: 'input',
			autoExpandTools: true,
		});

		expect(screen.getByText('Subagent')).toBeTruthy();
		expect(screen.getByText('Spawn agent: review-auth')).toBeTruthy();
		expect(screen.getByText('Action:')).toBeTruthy();
		expect(screen.getByText('Review auth boundaries')).toBeTruthy();
		expect(container.querySelector('#tool-input-tool-codex-subagent-1')).toBeTruthy();
	});

	it('suppresses WriteStdin rows entirely', () => {
		const { container } = render(ChatToolEventRenderer, {
			toolMessage: new WriteStdinToolUseMessage('', 'tool-7', {
				session_id: 123,
				yield_time_ms: 30000,
				max_output_tokens: 4000,
			}),
			mode: 'input',
		});

		expect(screen.queryByText('WriteStdin')).toBeNull();
		expect(screen.queryByText('123')).toBeNull();
		expect(container.childElementCount).toBe(0);
	});

	it('renders OpenCode background work and all cancellation targets', () => {
		const wait = render(ChatToolEventRenderer, {
			toolMessage: new OpenCodeWaitToolUseMessage('', 'wait'),
			mode: 'input',
		});
		expect(wait.container.textContent).toContain('Background work');
		const cancel = render(ChatToolEventRenderer, {
			toolMessage: new OpenCodeCancelToolUseMessage('', 'cancel', ['job-a', 'job-b']),
			mode: 'input',
		});
		expect(cancel.container.textContent).toContain('job-a, job-b');
	});

	it('suppresses Wait rows and paired results entirely', () => {
		const { container } = render(ChatToolEventRenderer, {
			toolMessage: new WaitToolUseMessage('', 'tool-wait', '46', 30000, 12000),
			toolResult: { content: { raw: 'Script completed' }, isError: false },
			mode: 'input',
		});

		expect(screen.queryByText('Wait')).toBeNull();
		expect(screen.queryByText('Script completed')).toBeNull();
		expect(container.childElementCount).toBe(0);
	});

	it('renders Bash as a highlighted shell command on the shared card surface', async () => {
		const command = 'if true; then echo "ready"; fi';
		const { container } = render(ChatToolEventRenderer, {
			toolMessage: new BashToolUseMessage('', 'bash-1', command),
			mode: 'input',
		});

		const code = container.querySelector('code.code-highlight');
		expect(code?.textContent).toBe(`$ ${command}`);
		expect(code?.classList.contains('text-xs')).toBe(true);
		expect(code?.classList.contains('font-mono')).toBe(true);
		expect(code?.classList.contains('block')).toBe(true);
		expect(code?.classList.contains('leading-[1.25]')).toBe(true);
		expect(code?.classList.contains('whitespace-pre-wrap')).toBe(true);
		expect(code?.classList.contains('break-all')).toBe(true);
		expect(code?.querySelector('span')?.classList.contains('w-5')).toBe(true);

		const card = code?.closest('article');
		expect(card?.classList.contains('rounded-xl')).toBe(true);
		expect(card?.classList.contains('border')).toBe(true);
		expect(card?.classList.contains('shadow-sm')).toBe(true);
		expect(card?.classList.contains('bg-chat-bash-row')).toBe(true);
		expect(card?.classList.contains('px-3')).toBe(true);
		expect(card?.classList.contains('py-2')).toBe(true);
		expect(container.querySelector('.markdown-code-block')).toBeNull();
		expect(container.querySelector('pre')).toBeNull();
		expect(container.querySelector('button')).toBeNull();
		expect(screen.queryByText('Bash')).toBeNull();
		expect(container.children).toHaveLength(1);
		expect(container.firstElementChild?.classList.contains('my-0.5')).toBe(true);

		await waitFor(
			() => {
				expect(code?.querySelector('.cm-code-keyword')).toBeTruthy();
				expect(code?.querySelector('.cm-code-string')).toBeTruthy();
			},
			{ timeout: 5_000 },
		);
		expect(code?.textContent).toBe(`$ ${command}`);
	});

	it('highlights unknown tool inputs as JSON within the existing details view', async () => {
		const { container } = render(ChatToolEventRenderer, {
			toolMessage: new UnknownToolUseMessage('', 'unknown-1', 'custom_tool', {
				path: '/tmp/example',
				recursive: true,
			}),
			mode: 'input',
			autoExpandTools: true,
		});

		const code = container.querySelector('pre.code-highlight');
		expect(code?.textContent).toContain('"path": "/tmp/example"');
		expect(code?.classList.contains('p-2')).toBe(true);
		expect(code?.classList.contains('whitespace-pre-wrap')).toBe(true);

		await waitFor(
			() => {
				expect(code?.querySelector('.cm-code-string')).toBeTruthy();
			},
			{ timeout: 5_000 },
		);
	});

	it('always renders wrapped Exec source inline with its language label', async () => {
		const code = 'const value = 1 < 2;';
		const { container } = render(ChatToolEventRenderer, {
			toolMessage: new ExecToolUseMessage('', 'exec-1', code, 'javascript'),
			mode: 'input',
			autoExpandTools: false,
		});

		expect(screen.getByText('Exec javascript')).toBeTruthy();
		expect(screen.queryByText('Code')).toBeNull();
		expect(container.querySelector('.markdown-code-block')).toBeNull();
		expect(container.querySelector('pre')).toBeNull();

		const codeElement = container.querySelector('code.code-highlight');
		expect(codeElement?.textContent).toBe(code);
		expect(codeElement?.closest('article')?.classList.contains('bg-chat-bash-row')).toBe(true);
		expect(container.querySelector('#tool-body-tool-input-exec-1')).toBeNull();
		expect(codeElement?.classList.contains('whitespace-pre-wrap')).toBe(true);
		expect(codeElement?.classList.contains('break-all')).toBe(true);
		await waitFor(
			() => {
				expect(codeElement?.querySelector('.cm-code-keyword')).toBeTruthy();
			},
			{ timeout: 5_000 },
		);
	});

	it('does not render a generic result card for Exec special results', () => {
		const { container } = render(ChatToolEventRenderer, {
			toolMessage: new ExecToolUseMessage('', 'exec-2', 'text("ok")', 'javascript'),
			toolResult: { content: { raw: 'ok' }, isError: false },
			mode: 'input',
			autoExpandTools: false,
		});

		expect(container.querySelector('#tool-result-exec-2')).toBeNull();
		expect(screen.queryByText('ok')).toBeNull();
	});
});

describe('tool result and jump behavior', () => {
	it('does not offer a jump to a suppressed result', () => {
		render(ChatToolEventRenderer, {
			toolMessage: new WebSearchToolUseMessage('', 'search', 'example'), mode: 'input',
			toolResult: { content: { raw: '  ' } }, resultAnchorId: 'hidden-result',
		});
		expect(screen.queryByLabelText('Jump to results')).toBeNull();
	});
	it('renders jump-to-results link for Glob when toolResult is present', () => {
		const toolResult = {
			content: { filenames: ['a.ts', 'b.ts'], numFiles: 2 },
		};
			render(ChatToolEventRenderer, {
				toolMessage: new GlobToolUseMessage('', 'tool-glob-1', '**/*.ts'),
				toolResult,
				mode: 'input',
				resultAnchorId: 'tool-result-generation-1:23',
			});

		const jumpLink = screen.getByLabelText('Jump to results');
		expect(jumpLink).toBeTruthy();
		expect(jumpLink.getAttribute('href')).toBe('#tool-result-generation-1:23');
		expect(document.querySelector('[data-chat-tool-result-placeholder]')).toBeNull();
	});

	it('reserves the result-link geometry before a Glob result arrives', () => {
		const { container } = render(ChatToolEventRenderer, {
			toolMessage: new GlobToolUseMessage('', 'tool-glob-2', '**/*.ts'),
			mode: 'input',
		});

		expect(screen.queryByLabelText('Jump to results')).toBeNull();
		expect(container.querySelector('[data-chat-tool-result-placeholder]')).toBeTruthy();
	});

		it('renders a Glob result as its own anchored row', () => {
		const toolResult = {
			content: { filenames: ['src/a.ts', 'src/b.ts'], numFiles: 2 },
		};
			const { container } = render(ChatToolEventRenderer, {
				toolMessage: new GlobToolUseMessage('', 'tool-glob-3', '**/*.ts'),
				toolResult,
				mode: 'result',
				resultAnchorId: 'tool-result-generation-1:25',
			});

			const anchor = container.querySelector('[id="tool-result-generation-1:25"]');
		expect(anchor).toBeTruthy();
	});

	it('renders result title derived from tool result data', () => {
		const toolResult = {
			content: { filenames: ['one.ts'], numFiles: 1 },
		};
			render(ChatToolEventRenderer, {
				toolMessage: new GlobToolUseMessage('', 'tool-glob-4', '*.ts'),
				toolResult,
				mode: 'result',
			autoExpandTools: true,
		});

		expect(screen.getByText('Found 1 file')).toBeTruthy();
	});

	it('renders plural file count in result title', () => {
		const toolResult = {
			content: { filenames: ['a.ts', 'b.ts', 'c.ts'], numFiles: 3 },
		};
			render(ChatToolEventRenderer, {
				toolMessage: new GlobToolUseMessage('', 'tool-glob-5', '*.ts'),
				toolResult,
				mode: 'result',
			autoExpandTools: true,
		});

		expect(screen.getByText('Found 3 files')).toBeTruthy();
	});

	it('renders grep result title from total match count', () => {
		const toolResult = {
			content: {
				filenames: ['src/a.ts', 'src/b.ts'],
				numFiles: 2,
				totalMatches: 5,
			},
		};
			render(ChatToolEventRenderer, {
				toolMessage: new GrepToolUseMessage('', 'tool-grep-1', 'needle', 'src'),
				toolResult,
				mode: 'result',
			autoExpandTools: true,
		});

		expect(screen.getByText('Found 5 matches')).toBeTruthy();
	});
});

describe('ChatToolEventRenderer Garcon Script', () => {
	const view = '3502b645-222b-49d2-ac39-1c91f9fb1174';
	const toolId = `garcon-script:${view}`;
	const result = (content: Record<string, unknown>) => ({ content, isError: content.status === 'error' });

	it('renders highlighted source on the Bash card surface under an Exec garcon-script header', async () => {
		const source = '# Synthetic note\nreturn "**not markdown**"';
		const { container } = render(ChatToolEventRenderer, {
			toolMessage: new GarconScriptToolUseMessage('', toolId, { code: source }, 'ordinary'),
			mode: 'input',
		});
		const card = container.querySelector('[data-garcon-script-tool] article');
		expect(card?.classList.contains('bg-chat-bash-row')).toBe(true);
		expect(screen.getAllByText(/garcon.script/i)).toHaveLength(1);
		expect(screen.getByText('Exec garcon-script')).toBeTruthy();
		expect(container.querySelector('.markdown-code-block')).toBeNull();
		expect(container.querySelector('[aria-expanded]')).toBeNull();
		const code = card?.querySelector('code.code-highlight');
		await waitFor(
			() => {
				expect(code?.querySelector('.cm-code-comment')?.textContent).toBe('# Synthetic note');
				expect(code?.querySelector('.cm-code-keyword')?.textContent).toBe('return');
			},
			{ timeout: 5_000 },
		);
		expect(code?.textContent).toBe(source);
	});

	it.each([
		['garcon-script', new GarconScriptToolUseMessage('', toolId, { code: 'return 1' }, 'ordinary')],
		['Exec', new ExecToolUseMessage('', 'exec-copy', 'return 1', 'javascript')],
	])('copies the %s source and announces success', async (_name, toolMessage) => {
		const writeText = vi.spyOn(navigator.clipboard, 'writeText').mockResolvedValue(undefined);
		try {
			render(ChatToolEventRenderer, { toolMessage, mode: 'input' });
			await fireEvent.click(screen.getByRole('button', { name: 'Copy to clipboard' }));
			expect(await screen.findByRole('button', { name: 'Copied' })).toBeTruthy();
			expect(writeText).toHaveBeenCalledExactlyOnceWith('return 1');
		} finally {
			writeText.mockRestore();
		}
	});

	it('separates the outcome from the source and omits the separator without one', () => {
		const toolMessage = new GarconScriptToolUseMessage('', toolId, { code: 'return 1' }, 'ordinary');
		const finished = render(ChatToolEventRenderer, {
			toolMessage,
			toolResult: result({
				type: 'garcon-script-result', requestViewId: view, requestOrdinal: 2,
				status: 'ok', returnKind: 'value', effectCount: 0,
			}),
			mode: 'input',
		});
		const outcome = finished.container.querySelector('article [data-garcon-script-outcome]');
		expect(outcome?.classList.contains('border-t')).toBe(true);
		expect(outcome?.textContent).toContain('Value returned');
		expect(outcome?.previousElementSibling?.textContent).toBe('return 1');
		finished.unmount();

		const shared = render(ChatToolEventRenderer, { toolMessage, mode: 'input', showScriptStatus: false });
		expect(shared.container.querySelector('[data-garcon-script-outcome]')).toBeNull();
	});

	it('renders placeholders as displayable evidence', () => {
		const redacted = render(ChatToolEventRenderer, {
			toolMessage: new GarconScriptToolUseMessage('', toolId, { unavailable: 'redacted' }, 'ordinary'),
			mode: 'input',
		});
		expect(redacted.container.textContent).toContain('Script source redacted');
		expect(redacted.container.querySelector('code')).toBeNull();
		expect(redacted.container.querySelector('button')).toBeNull();
		const rejected = render(ChatToolEventRenderer, {
			toolMessage: new GarconScriptToolUseMessage(
				'', toolId, { unavailable: 'rejected', code: 'MIXED_SCRIPT_COMMANDS' }, 'ordinary',
			),
			mode: 'input',
		});
		expect(rejected.container.textContent).toContain('Script source unavailable (MIXED_SCRIPT_COMMANDS)');
	});

	it.each([
		[{ status: 'ok', returnKind: 'value', effectCount: 0 }, 'Value returned'],
		[{ status: 'ok', returnKind: 'silent', effectCount: 0 }, 'Ran silently'],
		[{ status: 'ok', returnKind: 'none', effectCount: 0 }, 'Returned none'],
		[{ status: 'unknown', returnKind: 'silent', effectCount: 1 }, 'Script outcome unknown'],
	])('renders inline script results for %j', (fields, label) => {
		const { container } = render(ChatToolEventRenderer, {
			toolMessage: new GarconScriptToolUseMessage('', toolId, { code: 'return 1' }, 'ordinary'),
			toolResult: result({
				type: 'garcon-script-result', requestViewId: view, requestOrdinal: 2,
				executorId: 'remote-1', ...fields,
			}),
			mode: 'input',
		});
		const summary = container.querySelector(`[data-garcon-script-result="${fields.status}"]`);
		expect(summary?.textContent).toContain(label);
		if (fields.status === 'unknown') {
			expect(summary?.textContent).toContain('Effects may have happened.');
			expect(summary?.textContent).toContain('Recorded effects: 1');
		}
		expect(container.textContent).toContain('garcon-script');
	});

	it('renders failed results with code, line, effects and the plain-language denial cause', () => {
		const { container } = render(ChatToolEventRenderer, {
			toolMessage: new GarconScriptToolUseMessage('', toolId, { code: 'return 1' }, 'ordinary'),
			toolResult: result({
				type: 'garcon-script-result', requestViewId: view, requestOrdinal: 2,
				status: 'error', returnKind: 'silent', effectCount: 2, code: 'SYNTAX', line: 3,
				denialCause: 'executor-limit', executorId: 'remote-1',
			}),
			mode: 'input',
		});
		const summary = container.querySelector('[data-garcon-script-result="error"]');
		expect(summary?.textContent).toContain('Script failed');
		expect(summary?.textContent).toContain('SYNTAX');
		expect(summary?.textContent).toContain('Line 3');
		expect(summary?.textContent).toContain('Recorded effects: 2');
		expect(summary?.textContent).toContain('The target is outside the permitted scope.');
	});

	it('shows paired child and watch updates alongside the command', () => {
		const { container } = render(ChatToolEventRenderer, {
			toolMessage: new GarconScriptToolUseMessage('', toolId, { code: 'return 1' }, 'ordinary'),
			scriptUpdates: [
				new GarconScriptUpdateMessage('', toolId, 'child:0', 'child', 'error', 1, view, 2, 'CHILD_INTERRUPTED'),
				new GarconScriptUpdateMessage('', toolId, 'watch:1', 'watch', 'unknown', 3, view, 2),
			],
			mode: 'input',
		});
		const updates = container.querySelector('[data-garcon-script-updates]');
		expect(updates?.textContent).toContain('Child update');
		expect(updates?.textContent).toContain('CHILD_INTERRUPTED');
		expect(updates?.textContent).toContain('Watch update');
		expect(updates?.textContent).toContain('Count: 3');
	});

	it('lets a terminal result win over stale activity for an individual command', () => {
		const { container } = render(ChatToolEventRenderer, {
			toolMessage: new GarconScriptToolUseMessage('', toolId, { code: 'return 1' }, 'ordinary'),
			toolResult: result({
				type: 'garcon-script-result', requestViewId: view, requestOrdinal: 2,
				status: 'ok', returnKind: 'value', effectCount: 0,
			}),
			scriptActivityState: {
				status: 'fresh',
				activities: [{ requestViewId: view, requestOrdinal: 2, toolId, phase: 'waiting' }],
			},
			scriptRequestViewId: view,
			scriptRequestOrdinal: 2,
			mode: 'input',
		});
		expect(container.querySelector('[data-garcon-script-result="ok"]')?.textContent).toContain('Value returned');
		expect(screen.queryByText('Waiting for approval')).toBeNull();
		expect(container.querySelector('[data-script-command-status]')).toBeNull();
	});

	it('shows current activity, pending refresh and unavailable status without indefinite running', () => {
		const toolMessage = new GarconScriptToolUseMessage('', toolId, { code: 'return 1' }, 'ordinary');
		const matched = render(ChatToolEventRenderer, {
			toolMessage,
			scriptActivityState: {
				status: 'fresh',
				activities: [{ requestViewId: view, requestOrdinal: 2, toolId, phase: 'running' }],
			},
			scriptRequestViewId: view,
			scriptRequestOrdinal: 2,
			mode: 'input',
		});
		expect(matched.container.querySelector('[data-script-command-status="running"]')?.textContent).toContain('Running');
		matched.unmount();

		const oldView = render(ChatToolEventRenderer, {
			toolMessage,
			scriptActivityState: {
				status: 'fresh',
				activities: [{ requestViewId: '11111111-1111-4111-8111-111111111111', requestOrdinal: 2, toolId, phase: 'running' }],
			},
			scriptRequestViewId: view,
			scriptRequestOrdinal: 2,
			mode: 'input',
		});
		expect(oldView.container.querySelector('[data-script-command-status="unavailable"]')?.textContent).toContain('Status unavailable');
		expect(oldView.container.textContent).not.toContain('Running');
		oldView.unmount();

		const pending = render(ChatToolEventRenderer, {
			toolMessage,
			scriptActivityState: { status: 'pending-refresh' },
			scriptRequestViewId: view,
			scriptRequestOrdinal: 2,
			mode: 'input',
		});
		expect(pending.container.querySelector('[data-script-command-status="pending-refresh"]')?.textContent).toContain('Checking status');
		expect(pending.container.textContent).not.toContain('Running');
		pending.unmount();

		const unavailable = render(ChatToolEventRenderer, {
			toolMessage,
			scriptActivityState: { status: 'fresh', activities: [] },
			scriptRequestViewId: view,
			scriptRequestOrdinal: 2,
			mode: 'input',
		});
		expect(unavailable.container.querySelector('[data-script-command-status="unavailable"]')?.textContent).toContain('Status unavailable');
	});

	it('announces script status changes without repeating the command source', () => {
		const source = 'return "secret-source-token"';
		render(ChatToolEventRenderer, {
			toolMessage: new GarconScriptToolUseMessage('', toolId, { code: source }, 'ordinary'),
			scriptActivityState: {
				status: 'fresh',
				activities: [{ requestViewId: view, requestOrdinal: 2, toolId, phase: 'waiting' }],
			},
			scriptRequestViewId: view,
			scriptRequestOrdinal: 2,
			mode: 'input',
		});
		const status = screen.getByRole('status');
		expect(status.textContent).toContain('Waiting for approval');
		expect(status.textContent).not.toContain(source);
		expect(status.textContent).not.toContain('secret-source-token');
	});
});
