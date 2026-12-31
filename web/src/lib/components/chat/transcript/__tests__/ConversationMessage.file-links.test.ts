import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
	AssistantMessage,
	CommandOutputMessage,
	TranscriptNoticeMessage,
	UserMessage,
	ThinkingMessage,
	CliRowMessage,
	CompactionMessage,
	ExitPlanModeToolUseMessage,
	CursorCreatePlanToolUseMessage,
	AmpOracleToolUseMessage,
	PermissionRequestMessage,
} from '$shared/chat-types';
import { parseChatId } from '$shared/chat-id';
import type { ConversationDisclosureStatePort } from '../conversation-feed-item-state.svelte.js';
import { ApiError } from '$lib/api/client.js';
import * as filesApi from '$lib/api/files.js';
import ConversationMessageHost from './ConversationMessageHost.svelte';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';

const TS = '2026-05-14T00:00:00.000Z';

describe('ConversationMessage file links', () => {
	it('uses immutable command origin after cwd and executor changes', async () => {
		const openAuto = vi.fn();
		render(ConversationMessageHost, {
			message: new CommandOutputMessage(TS, 'command-1', 'stdout', 'markdown', '[report](REPORT.md)',
				{ executorId: 'local', projectPath: '/workspace/original' }),
			openAuto, chatContext: { chatId: 'chat-1', executorId: remoteExecutor.id, projectPath: '/worker/next' },
			executors: [localExecutor, remoteExecutor],
		});
		await fireEvent.click(screen.getByRole('link', { name: 'report' }));
		expect(openAuto).toHaveBeenCalledWith(expect.objectContaining({
			executorId: 'local', fileRootPath: '/workspace', relativePath: 'original/REPORT.md',
		}));
	});

	it.each([
		['assistant', new AssistantMessage(TS, 'Open [report](REPORT.md)')],
		['permission', new PermissionRequestMessage(TS, 'synthetic-plan',
			new ExitPlanModeToolUseMessage(TS, 'synthetic-tool', 'Open [report](REPORT.md)'))],
	] as const)('explains a relative link before the executor root loads in %s', async (_kind, message) => {
		const openAuto = vi.fn();
		render(ConversationMessageHost, {
			message, openAuto,
			executors: [{ ...localExecutor, projectBasePath: null }],
			executorUpdate: [localExecutor],
		});
		await fireEvent.click(screen.getByRole('link', { name: 'report' }));
		expect(openAuto).not.toHaveBeenCalled();
		expect(screen.getByText('Cannot open REPORT.md: the accessible folder is not available yet. Wait for the executor to connect and try again.')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Update executors' }));
		await fireEvent.click(screen.getByRole('link', { name: 'report' }));
		expect(openAuto).toHaveBeenCalledOnce();
		expect(openAuto).toHaveBeenCalledWith(expect.objectContaining({
			fileRootPath: '/workspace', relativePath: 'project/REPORT.md',
		}));
	});
	it('uses the Local executor root while the shell still has its startup default', async () => {
		const openAuto = vi.fn();
		render(ConversationMessageHost, {
			message: new AssistantMessage(TS, 'Open [report](/tmp/report.md)'),
			openAuto,
			projectBasePath: '/',
			chatProjectPath: '/workspace/project',
			executors: [localExecutor],
		});
		await fireEvent.click(screen.getByRole('link', { name: 'report' }));
		expect(openAuto).not.toHaveBeenCalled();
		expect(screen.getByRole('alert').textContent).toContain('outside the accessible folder /workspace');
	});
	it('opens a remote panel link on its owning executor while Local is selected', async () => {
		const openAuto = vi.fn();
		render(ConversationMessageHost, {
			message: new AssistantMessage(TS, 'Open [remote file](file.txt)'),
			openAuto,
			chatContext: {
				chatId: 'remote-chat',
				executorId: remoteExecutor.id,
				projectPath: '/worker/project',
			},
			executors: [
				localExecutor,
				{
					...remoteExecutor,
					executorServices: { files: true, git: false, gh: false, terminals: false, directoryCreation: true, browser: false, scriptEvaluation: true },
				},
			],
		});
		await fireEvent.click(screen.getByRole('link', { name: 'remote file' }));
		expect(openAuto).toHaveBeenCalledWith(
			expect.objectContaining({
				executorId: remoteExecutor.id,
				fileRootPath: '/worker',
				relativePath: 'project/file.txt',
			}),
		);
	});

	it('does not redirect an unavailable remote panel link to Local', async () => {
		const openAuto = vi.fn();
		render(ConversationMessageHost, {
			message: new AssistantMessage(TS, 'Open [remote file](file.txt)'),
			openAuto,
			chatContext: {
				chatId: 'remote-chat',
				executorId: remoteExecutor.id,
				projectPath: '/workspace/project',
			},
			executors: [
				localExecutor,
				{
					...remoteExecutor,
					availability: 'offline',
					executorServices: { files: true, git: false, gh: false, terminals: false, directoryCreation: true, browser: false, scriptEvaluation: true },
				},
			],
		});
		await fireEvent.click(screen.getByRole('link', { name: 'remote file' }));
		expect(openAuto).not.toHaveBeenCalled();
		expect(screen.getByText('Files are unavailable on this executor.')).toBeTruthy();
	});
	it('opens absolute markdown links under base but outside the chat project', async () => {
		const openAuto = vi.fn();
		render(ConversationMessageHost, {
			message: new AssistantMessage(TS, 'Open [readme](/workspace/other/README.md)'),
			openAuto,
			projectBasePath: '/workspace',
			chatProjectPath: '/workspace/current',
		});

		await fireEvent.click(screen.getByRole('link', { name: 'readme' }));

		expect(openAuto).toHaveBeenCalledWith(
			expect.objectContaining({
				fileRootPath: '/workspace',
				relativePath: 'other/README.md',
				origin: 'window-main',
				reason: 'link',
			}),
		);
		expect(openAuto.mock.calls[0]?.[0]).not.toHaveProperty('chatId');
	});

	it.each([
		{ href: './assets/', role: 'link', relativePath: 'current/assets' },
		{ href: '.', role: 'link', relativePath: 'current' },
		{ href: 'file:///workspace/', relativePath: '.' },
		{ href: 'file:///workspace/build.v1', relativePath: 'build.v1' },
		{ href: 'file:///workspace/shared/preview%20one.png', relativePath: 'shared/preview one.png' },
		{ href: 'sandbox:/mnt/data/report%20one.pdf', root: '/mnt/data', relativePath: 'report one.pdf' },
		{ href: 'SANDBOX:/workspace/src/main.ts#L42', relativePath: 'src/main.ts', line: 42 },
		{ href: 'FILE:///workspace/src/main.ts#L42', relativePath: 'src/main.ts', line: 42 },
		{ href: 'file:///workspace/report%23v1%3F.md#L7', relativePath: 'report#v1?.md', line: 7 },
		{ href: 'file:///workspace/report.md?ref=a%5Cb%2Fc#L7', relativePath: 'report.md', line: 7 },
		{ href: '/workspace/main.ts:4%32:7', role: 'link', relativePath: 'main.ts', line: 42, col: 7 },
		{ href: 'file:///workspace/main.ts:4%32:%37', relativePath: 'main.ts', line: 42, col: 7 },
		{
			href: 'file:///C:/workspace/src/main.ts:12',
			root: 'C:/workspace',
			relativePath: 'src/main.ts',
			line: 12,
		},
	])(
		'opens $href from the executor root',
		async ({ href, role = 'button', root = '/workspace', relativePath, line, col }) => {
			const openAuto = vi.fn();
			render(ConversationMessageHost, {
				message: new AssistantMessage(TS, `Open [file](${href})`),
				openAuto,
				projectBasePath: root,
				chatProjectPath: `${root}/current`,
			});

			const action = screen.getByRole(role, { name: 'file' });
			if (role === 'button') expect(action.closest('a[href]')).toBeNull();
			await fireEvent.click(action);
			expect(openAuto).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
				executorId: 'local', fileRootPath: root, relativePath, line, col, mode: 'auto', reason: 'link',
			}));
		},
	);

	it('carries the mobile presentation origin', async () => {
		const openAuto = vi.fn();
		render(ConversationMessageHost, {
			message: new AssistantMessage(TS, 'Open [readme](README.md)'),
			openAuto,
			isMobile: true,
		});

		await fireEvent.click(screen.getByRole('link', { name: 'readme' }));

		expect(openAuto).toHaveBeenCalledWith(
			expect.objectContaining({
				relativePath: 'project/README.md',
				origin: 'mobile',
			}),
		);
	});

	it('resolves sibling relative links from the chat project under the base root', async () => {
		const openAuto = vi.fn();
		render(ConversationMessageHost, {
			message: new AssistantMessage(TS, 'Open [shared](../shared/README.md:12)'),
			openAuto,
			projectBasePath: '/workspace',
			chatProjectPath: '/workspace/current',
		});

		await fireEvent.click(screen.getByRole('link', { name: 'shared' }));

		expect(openAuto).toHaveBeenCalledWith(
			expect.objectContaining({
				fileRootPath: '/workspace',
				relativePath: 'shared/README.md',
				line: 12,
			}),
		);
	});

	it('does not open absolute markdown links outside the base path', async () => {
		const openAuto = vi.fn();
		render(ConversationMessageHost, {
			message: new AssistantMessage(TS, 'Open [secret](/tmp/secret.md)'),
			openAuto,
			projectBasePath: '/workspace',
			chatProjectPath: '/workspace/current',
		});

		await fireEvent.click(screen.getByRole('link', { name: 'secret' }));

		expect(openAuto).not.toHaveBeenCalled();
		expect(screen.getByRole('alert').textContent).toContain(
			'outside the accessible folder /workspace',
		);
	});

	it('does not resolve received inter-agent file links against the receiving chat project', async () => {
		const openAuto = vi.fn();
		render(ConversationMessageHost, {
			message: new TranscriptNoticeMessage(TS, 'Open [config](src/config.ts)', {
				type: 'inter-agent-message-received',
				fromChatId: '1788090107980900',
			}),
			openAuto,
			projectBasePath: '/workspace',
			chatProjectPath: '/workspace/receiver',
		});

		await fireEvent.click(screen.getByRole('link', { name: 'config' }));

		expect(openAuto).not.toHaveBeenCalled();
	});
	it('opens file links from a marked parent reply against the current project', async () => {
		const openAuto = vi.fn();
		const fromChatId = '1788090107980900';
		render(ConversationMessageHost, {
			message: new UserMessage(
				TS,
				`Reply from child chat ${fromChatId}:\nOpen [config](src/config.ts)`,
				undefined,
				undefined,
				{ origin: 'cli', replyFrom: parseChatId(fromChatId) },
			),
			openAuto,
			projectBasePath: '/workspace',
			chatProjectPath: '/workspace/receiver',
		});

		await fireEvent.click(screen.getByRole('link', { name: 'config' }));

		expect(openAuto).toHaveBeenCalledWith(expect.objectContaining({
			fileRootPath: '/workspace', relativePath: 'receiver/src/config.ts',
		}));
	});
});

describe('ConversationMessage local images', () => {
	const content = '![Capture](capture.png)';
	const disclosureState = {
		open: () => true,
		setOpen: () => {},
	} satisfies ConversationDisclosureStatePort;
	beforeEach(() => {
		vi.stubGlobal('IntersectionObserver', undefined);
		vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:preview');
		vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {});
		vi.spyOn(filesApi, 'readContent').mockResolvedValue({
			blob: new Blob(['synthetic image'], { type: 'image/png' }),
			revision: 'v1:synthetic',
		});
	});

	afterEach(() => {
		cleanup();
		vi.restoreAllMocks();
		vi.unstubAllGlobals();
	});

	it.each([
		['assistant', new AssistantMessage(TS, '[report](REPORT.md)\n\n![Capture](capture.png)')],
		['permission', new PermissionRequestMessage(TS, 'permission-stale',
			new ExitPlanModeToolUseMessage(TS, 'tool-stale', '[report](REPORT.md)\n\n![Capture](capture.png)'))],
	] as const)('withholds links and images without an authoritative binding in %s', async (_label, message) => {
		const openAuto = vi.fn();
		render(ConversationMessageHost, {
			message,
			disclosureState,
			openAuto,
			chatContext: {
				chatId: 'remote-chat',
				executorId: remoteExecutor.id,
				projectPath: '/worker/project',
				executorBindingAuthoritative: false,
			},
			executors: [localExecutor, remoteExecutor],
		});
		await fireEvent.click(screen.getByRole('link', { name: 'report' }));
		expect(openAuto).not.toHaveBeenCalled();
		await waitFor(() => expect(screen.getByText('Unable to load image')).toBeTruthy());
		expect(filesApi.readContent).not.toHaveBeenCalled();
	});

	it('restores rich tool file opens only with an authoritative binding', async () => {
		const openAuto = vi.fn();
		const staleContext = {
			chatId: 'remote-chat',
			executorId: remoteExecutor.id,
			projectPath: '/worker/project',
			executorBindingAuthoritative: false,
		};
		const rendered = render(ConversationMessageHost, {
			message: new AmpOracleToolUseMessage(TS, 'tool-stale', '[report](REPORT.md)'),
			disclosureState,
			openAuto,
			chatContext: staleContext,
			executors: [localExecutor, {
				...remoteExecutor,
				executorServices: { files: true, git: false, gh: false, terminals: false, directoryCreation: true, browser: false, scriptEvaluation: true },
			}],
		});
		expect(screen.getByText('report').closest('a[href], button')).not.toBeNull();
		await fireEvent.click(screen.getByRole('link', { name: 'report' }));
		expect(openAuto).not.toHaveBeenCalled();
		await rendered.rerender({
			chatContext: { ...staleContext, executorBindingAuthoritative: true },
		});
		const restoredAction = screen.getByText('report').closest('a[href], button');
		expect(restoredAction).not.toBeNull();
		await fireEvent.click(restoredAction!);
		expect(openAuto).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
			executorId: remoteExecutor.id,
			fileRootPath: '/worker',
			relativePath: 'project/REPORT.md',
		}));
	});

	it.each([
		['user', new UserMessage(TS, content)],
		['thinking', new ThinkingMessage(TS, content)],
		['CLI', new CliRowMessage(TS, content, { style: 'info' }, 'markdown')],
		['compaction', new CompactionMessage(TS, 'auto', content)],
		['handoff', new TranscriptNoticeMessage(TS, content, { type: 'handoff-summary' })],
		[
			'outbound message',
			new TranscriptNoticeMessage(TS, content, {
				type: 'inter-agent-message-outcome',
				results: [{ chatId: '1700000000000001', status: 'delivered' }],
			}),
		],
		['plan', new ExitPlanModeToolUseMessage(TS, 'tool-plan', content)],
		['generic tool', new AmpOracleToolUseMessage(TS, 'tool-oracle', content)],
		[
			'plan permission',
			new PermissionRequestMessage(
				TS,
				'permission-plan',
				new ExitPlanModeToolUseMessage(TS, 'tool-plan', content),
			),
		],
		[
			'cursor plan permission',
			new PermissionRequestMessage(
				TS,
				'permission-cursor-plan',
				new CursorCreatePlanToolUseMessage(TS, 'tool-cursor-plan', content),
			),
		],
	] as const)('passes file context through %s Markdown', async (_label, message) => {
		const openAuto = vi.fn();
		render(ConversationMessageHost, { message, disclosureState, openAuto });
		await waitFor(() =>
			expect(screen.getByRole('img', { name: 'Capture' }).getAttribute('src')).toBe('blob:preview'),
		);
		expect(filesApi.readContent).toHaveBeenCalledWith(
			{
				executorId: 'local',
				projectPath: '/workspace',
				filePath: 'project/capture.png',
			},
			{ signal: expect.any(AbortSignal), cache: 'no-store' },
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Open image Capture' }));
		expect(openAuto).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
			executorId: 'local',
			fileRootPath: '/workspace',
			relativePath: 'project/capture.png',
			mode: 'auto',
			origin: 'window-main',
			reason: 'link',
		}));
	});

	it.each([
		['assistant', new AssistantMessage(TS, content)],
		[
			'plan',
			new PermissionRequestMessage(
				TS,
				'permission-plan',
				new ExitPlanModeToolUseMessage(TS, 'tool-plan', content),
			),
		],
		[
			'cursor plan',
			new PermissionRequestMessage(
				TS,
				'permission-cursor',
				new CursorCreatePlanToolUseMessage(TS, 'tool-cursor', content),
			),
		],
	] as const)(
		'waits for the authoritative executor root in %s Markdown',
		async (_label, message) => {
			render(ConversationMessageHost, {
				message,
				disclosureState,
				projectBasePath: '/',
				executors: [{ ...localExecutor, projectBasePath: null }],
				executorUpdate: [localExecutor],
			});
			await waitFor(() => expect(screen.getByText('Unable to load image')).toBeTruthy());
			expect(filesApi.readContent).not.toHaveBeenCalled();
			await fireEvent.click(screen.getByRole('button', { name: 'Update executors' }));
			await waitFor(() =>
				expect(screen.getByRole('img', { name: 'Capture' }).getAttribute('src')).toBe(
					'blob:preview',
				),
			);
			expect(filesApi.readContent).toHaveBeenCalledExactlyOnceWith(
				{ executorId: 'local', projectPath: '/workspace', filePath: 'project/capture.png' },
				{ signal: expect.any(AbortSignal), cache: 'no-store' },
			);
		},
	);

	it('does not read received inter-agent images from the receiving executor', async () => {
		render(ConversationMessageHost, {
			message: new TranscriptNoticeMessage(TS, content, {
				type: 'inter-agent-message-received',
				fromChatId: '1700000000000001',
			}),
			disclosureState,
		});
		await waitFor(() => expect(screen.getByText('Unable to load image')).toBeTruthy());
		expect(filesApi.readContent).not.toHaveBeenCalled();
	});

	it.each([
		['assistant', new AssistantMessage(TS, content)],
		[
			'plan',
			new PermissionRequestMessage(
				TS,
				'permission-plan',
				new ExitPlanModeToolUseMessage(TS, 'tool-plan', content),
			),
		],
		[
			'cursor plan',
			new PermissionRequestMessage(
				TS,
				'permission-cursor',
				new CursorCreatePlanToolUseMessage(TS, 'tool-cursor', content),
			),
		],
	] as const)('invalidates an old executor instance in %s Markdown', async (_label, message) => {
		let finish!: (result: Awaited<ReturnType<typeof filesApi.readContent>>) => void;
		vi.mocked(filesApi.readContent).mockImplementationOnce(
			() =>
				new Promise((resolve) => {
					finish = resolve;
				}),
		);
		render(ConversationMessageHost, {
			message,
			disclosureState,
			executorUpdate: [{ ...localExecutor, instanceId: 'replacement-instance' }],
		});
		await waitFor(() => expect(filesApi.readContent).toHaveBeenCalledOnce());
		const oldSignal = vi.mocked(filesApi.readContent).mock.calls[0][1]?.signal;
		await fireEvent.click(screen.getByRole('button', { name: 'Update executors' }));
		await waitFor(() => expect(filesApi.readContent).toHaveBeenCalledTimes(2));
		expect(oldSignal?.aborted).toBe(true);
		expect(filesApi.readContent).toHaveBeenLastCalledWith(
			{ executorId: 'local', projectPath: '/workspace', filePath: 'project/capture.png' },
			{ signal: expect.any(AbortSignal), cache: 'no-store' },
		);
		finish({ blob: new Blob(['retired image'], { type: 'image/png' }), revision: 'v1:retired' });
		await waitFor(() =>
			expect(screen.getByRole('img', { name: 'Capture' }).getAttribute('src')).toBe('blob:preview'),
		);
		expect(URL.createObjectURL).toHaveBeenCalledOnce();
	});

	it.each([
		['capture.png', 'project/capture.png'],
		['/worker/shared/capture.png', 'shared/capture.png'],
		['file:///worker/shared/capture%20%231.png', 'shared/capture #1.png'],
		['sandbox:/worker/shared/capture.png', 'shared/capture.png'],
	])(
		'loads %s from the owning executor, not the selected Local executor',
		async (href, filePath) => {
			const openAuto = vi.fn();
			render(ConversationMessageHost, {
				openAuto,
				message: new AssistantMessage(TS, `![Capture](${href})`),
				chatContext: {
					chatId: 'remote-chat',
					executorId: remoteExecutor.id,
					projectPath: '/worker/project',
				},
				executors: [
					localExecutor,
					{
						...remoteExecutor,
						executorServices: { files: true, git: false, gh: false, terminals: false, directoryCreation: true, browser: false, scriptEvaluation: true },
					},
				],
			});
			await waitFor(() =>
				expect(filesApi.readContent).toHaveBeenCalledWith(
					{
						executorId: remoteExecutor.id,
						projectPath: '/worker',
						filePath,
					},
					{ signal: expect.any(AbortSignal), cache: 'no-store' },
				),
			);
			expect((await screen.findByRole('img', { name: 'Capture' })).getAttribute('src')).toBe('blob:preview');
			await fireEvent.click(screen.getByRole('button', { name: 'Open image Capture' }));
			expect(openAuto).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
				executorId: remoteExecutor.id,
				fileRootPath: '/worker',
				relativePath: filePath,
				mode: 'auto',
			}));
		},
	);

	it.each(['?tag=%ZZ', '#%FF'])('rejects malformed file URL suffix %s', async (suffix) => {
		const openAuto = vi.fn();
		const href = `file:///workspace/preview.png${suffix}`;
		render(ConversationMessageHost, {
			message: new AssistantMessage(TS, `[file](${href})\n\n![Preview](${href})`),
			openAuto,
		});
		await fireEvent.click(screen.getByRole('button', { name: 'file' }));
		expect(openAuto).not.toHaveBeenCalled();
		expect(filesApi.readContent).not.toHaveBeenCalled();
		expect(screen.getByRole('alert').textContent).toContain('valid file path');
	});

	it.each([
		'sandbox:/mnt/data/example.png',
		'/outside/capture.png',
		'../../capture.png',
		'file:///workspace/../outside.png',
		'sandbox:/workspace/../outside.png',
	])(
		'does not request an image outside the configured root: %s',
		async (href) => {
			render(ConversationMessageHost, {
				message: new AssistantMessage(TS, `![Capture](${href})`),
			});
			expect(screen.getByText(/outside the accessible folder \/workspace/).textContent)
				.toContain('Ask the agent to save a copy');
			expect(screen.queryByRole('button', { name: 'Retry image Capture' })).toBeNull();
			expect(filesApi.readContent).not.toHaveBeenCalled();
		},
	);

	it('distinguishes a blocked sandbox image from a missing project copy on its executor', async () => {
		vi.mocked(filesApi.readContent).mockRejectedValueOnce(
			new ApiError(404, 'Missing', 'FILE_NOT_FOUND'),
		);
		render(ConversationMessageHost, {
			message: new AssistantMessage(TS, '![Example](sandbox:/mnt/data/example.png)\n\n![Copy](example.png)'),
			chatContext: { chatId: 'remote-chat', executorId: remoteExecutor.id, projectPath: '/worker/demo' },
			executors: [
				{ ...localExecutor, projectBasePath: '/mnt/data' },
				{ ...remoteExecutor, executorServices: { ...remoteExecutor.executorServices, files: true } },
			],
		});
		expect(screen.getByText(/outside the accessible folder \/worker/).textContent)
			.toContain('relative path');
		await screen.findByRole('button', { name: 'Retry image Copy' });
		expect(screen.getByText('Unable to load image')).toBeTruthy();
		expect(filesApi.readContent).toHaveBeenCalledExactlyOnceWith(
			{ executorId: remoteExecutor.id, projectPath: '/worker', filePath: 'demo/example.png' },
			{ signal: expect.any(AbortSignal), cache: 'no-store' },
		);
	});

	it('explains an executor boundary rejection for an apparently in-root image', async () => {
		vi.mocked(filesApi.readContent).mockRejectedValueOnce(
			new ApiError(403, 'Outside root', 'FILE_OUTSIDE_ROOT'),
		);
		render(ConversationMessageHost, { message: new AssistantMessage(TS, content) });
		await screen.findByText(/outside the accessible folder \/workspace/);
		await fireEvent.click(screen.getByRole('button', { name: 'Retry image Capture' }));
		await screen.findByRole('img', { name: 'Capture' });
		expect(screen.queryByText(/outside the accessible folder/)).toBeNull();
	});

	it('never falls back to Local for an unavailable remote executor', async () => {
		render(ConversationMessageHost, {
			message: new AssistantMessage(TS, '![Capture](capture.png)'),
			chatContext: {
				chatId: 'remote-chat',
				executorId: remoteExecutor.id,
				projectPath: '/worker/project',
			},
			executors: [localExecutor, { ...remoteExecutor, availability: 'offline' }],
		});
		await waitFor(() => expect(screen.getByText('Unable to load image')).toBeTruthy());
		expect(filesApi.readContent).not.toHaveBeenCalled();
	});
});
