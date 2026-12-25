import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { tick } from 'svelte';
import { DEFAULT_AGENT_ID } from '$shared/agents';
import type { RefinePromptResponse } from '$shared/prompt-refinement';
import { refinePrompt } from '$lib/api/prompt-refinement.js';
import { QueuedInputEditorState } from '$lib/chat/conversation/queued-input-editor-state.svelte.js';
import { createPromptComposerRefinementController } from '$lib/components/chat/composer/prompt-composer-refinement-controller.js';
import { PromptComposerUiState } from '$lib/components/chat/composer/prompt-composer-state.svelte.js';
import { createNewChatPromptRefinementController } from '$lib/components/chat/new-chat/new-chat-prompt-refinement-controller.js';
import { NewChatComposerEditorState } from '$lib/components/chat/new-chat/new-chat-composer-editor-state.svelte.js';
import { createQueuedInputRefinementController } from '$lib/components/chat/queue/queued-input-refinement-controller.js';
import { createSnippetTemplateRefinementController } from '$lib/components/snippets/snippet-template-refinement-controller.js';
import { SnippetFormState } from '$lib/components/snippets/snippet-form-state.svelte.js';
import { PromptEditorDialogState } from '$lib/prompt-editor/prompt-editor-dialog-state.svelte.js';
import type { NotificationsStore } from '$lib/stores/notifications.svelte.js';
import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte.js';
import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte.js';
import * as m from '$lib/paraglide/messages.js';

vi.mock('$lib/api/prompt-refinement.js', () => ({ refinePrompt: vi.fn<typeof refinePrompt>() }));

const owners = ['composer', 'new chat', 'queue', 'snippet'] as const;
type Owner = (typeof owners)[number];

function editorFocus(editor: PromptEditorDialogState | NewChatComposerEditorState) {
	return {
		open: () => {
			editor.open = true;
		},
		requests: () => editor.focusRequestId,
		caret: () => editor.selection.head,
	};
}

function setup(owner: Owner) {
	const textarea = document.createElement('textarea');
	textarea.value = 'original';
	document.body.append(textarea);
	const focus = vi.spyOn(textarea, 'focus');
	const selection = vi.spyOn(textarea, 'setSelectionRange');
	const notifications = {
		info: vi.fn<NotificationsStore['info']>(),
		error: vi.fn<NotificationsStore['error']>(),
	} satisfies Pick<NotificationsStore, 'info' | 'error'>;
	const transientLayers = new TransientLayerRegistry(new WorkspaceInteractionGate());
	const register = vi.spyOn(transientLayers, 'register');
	let blocked = false;
	let agentId: string = DEFAULT_AGENT_ID;
	let chatId = 'chat';
	let key = 'initial';
	const common = {
		notifications,
		transientLayers,
		textarea,
		get startBlocked() {
			return blocked;
		},
		get chatId() {
			return chatId;
		},
		get executionKey() {
			return key;
		},
	};
	const expanded = new PromptEditorDialogState();
	const pending = Promise.withResolvers<RefinePromptResponse>();
	vi.mocked(refinePrompt).mockReturnValue(pending.promise);
	function createAdapter() {
		switch (owner) {
			case 'composer': {
				const ui = new PromptComposerUiState();
				ui.composerEditorChatId = 'chat';
				ui.showFileMenu = true;
				ui.showSlashMenu = true;
				const composer = {
					inputText: 'original',
					contentRevision: 0,
					isDragActive: true,
					queueDraftSave: vi.fn(),
				} satisfies Parameters<typeof createPromptComposerRefinementController>[0]['composer'];
				const options = Object.assign(common, {
					ui,
					composer,
					sessions: { selectedChatId: 'chat' },
					visible: true,
					presented: true,
				}) satisfies Parameters<typeof createPromptComposerRefinementController>[0];
				return {
					controller: createPromptComposerRefinementController(options),
					options,
					get text() {
						return composer.inputText;
					},
					set text(value: string) {
						composer.inputText = value;
					},
					open() {
						ui.composerEditorOpen = true;
					},
					requests() {
						return ui.composerEditorFocusRequestId;
					},
					caret() {
						return ui.composerEditorSelection.head;
					},
					composer,
					ui,
					revise() {
						composer.contentRevision++;
					},
				};
			}
			case 'new chat': {
				const form = {
					firstMessage: 'original',
					contentRevision: 0,
					get agentId() {
						return agentId;
					},
					get executorId() {
						return key;
					},
				} satisfies Parameters<typeof createNewChatPromptRefinementController>[0]['form'];
				const editor = new NewChatComposerEditorState();
				const closePromptSurfaces = vi.fn<() => void>();
				const controller = createNewChatPromptRefinementController(
					Object.assign(common, {
						form,
						editor,
						closePromptSurfaces,
					}),
				);
				return {
					controller,
					get text() {
						return form.firstMessage;
					},
					set text(value: string) {
						form.firstMessage = value;
					},
					...editorFocus(editor),
					closePromptSurfaces,
					revise() {
						form.contentRevision++;
					},
				};
			}
			case 'queue': {
				const editor = new QueuedInputEditorState({ queue: null });
				editor.entryId = 'entry';
				editor.draft = 'original';
				const controller = createQueuedInputRefinementController(
					Object.assign(common, {
						editor,
						expandedEditor: expanded,
					}),
				);
				return {
					controller,
					get text() {
						return editor.draft;
					},
					set text(value: string) {
						editor.draft = value;
					},
					...editorFocus(expanded),
					revise() {
						editor.sessionRevision++;
					},
				};
			}
			case 'snippet': {
				const form = new SnippetFormState(() => []);
				form.template = 'original';
				const controller = createSnippetTemplateRefinementController(
					Object.assign(common, {
						form,
						editor: expanded,
						isCurrentForm: () => key === 'initial',
					}),
				);
				return {
					controller,
					get text() {
						return form.template;
					},
					set text(value: string) {
						form.template = value;
					},
					...editorFocus(expanded),
					revise() {
						form.template = 'temporary';
						form.template = 'original';
					},
				};
			}
		}
	}
	const adapter = createAdapter();
	const { controller } = adapter;
	let detach: ReturnType<typeof controller.layerAttachment> = undefined;
	function start() {
		controller.handleAction();
		expect(controller.pending).toBe(true);
		expect(refinePrompt).toHaveBeenCalledWith(
			{ draft: 'original', target: owner === 'snippet' ? 'snippet-template' : 'prompt' },
			expect.anything(),
		);
	}
	async function finish(text = 'better') {
		pending.resolve({ success: true, refinedPrompt: text });
		await pending.promise;
		await tick();
		await tick();
		expect(controller.pending).toBe(false);
	}
	return {
		adapter,
		controller,
		notifications,
		focus,
		selection,
		attachLayer() {
			detach = controller.layerAttachment(textarea);
			return register.mock.calls[0][0];
		},
		textarea,
		transientLayers,
		start,
		finish,
		pending,
		block() {
			blocked = true;
		},
		changeAgent() {
			agentId = 'codex';
		},
		changeChat() {
			chatId = 'other';
		},
		retarget() {
			key = 'other';
		},
		dispose() {
			controller.destroy();
			detach?.();
			textarea.remove();
		},
	};
}

afterEach(() => {
	vi.resetAllMocks();
});

describe.each(owners)('%s refinement', (owner) => {
	let fixture: ReturnType<typeof setup>;
	beforeEach(() => {
		fixture = setup(owner);
	});
	afterEach(() => fixture.dispose());

	it('requires an unblocked nonblank draft within the owner limit', () => {
		const { adapter, controller } = fixture;
		const max = owner === 'snippet' ? 32000 : 64000;
		adapter.text = '  ';
		expect(controller.canStart).toBe(false);
		adapter.text = 'x'.repeat(max + 1);
		expect(controller.canStart).toBe(false);
		adapter.text = 'x'.repeat(max);
		expect(controller.canStart).toBe(true);
		fixture.block();
		controller.handleAction();
		expect(refinePrompt).not.toHaveBeenCalled();
	});

	it.each(['inline', 'expanded'])('refines and focuses the %s editor', async (mode) => {
		const { adapter, start, finish, focus, selection, notifications } = fixture;
		if (mode === 'expanded') adapter.open();
		const focusAtNotification: number[] = [];
		notifications.info.mockImplementation(() => {
			focusAtNotification.push(adapter.requests());
			return 'notice';
		});
		start();
		if (adapter.composer) {
			expect(adapter.composer.isDragActive).toBe(false);
			expect(adapter.ui.showFileMenu || adapter.ui.showSlashMenu).toBe(false);
		}
		if ('closePromptSurfaces' in adapter)
			expect(adapter.closePromptSurfaces).toHaveBeenCalledOnce();
		await finish();
		expect(adapter.text).toBe('better');
		expect(focusAtNotification).toEqual([owner === 'composer' && mode === 'expanded' ? 1 : 0]);
		expect(notifications.info).toHaveBeenCalledWith(m.prompt_refinement_refined());
		if (adapter.composer) {
			expect(adapter.composer.queueDraftSave).toHaveBeenCalledWith('chat', 'better');
		}
		if (mode === 'expanded') {
			expect(adapter.requests()).toBe(1);
			expect(adapter.caret()).toBe(6);
			expect(focus).not.toHaveBeenCalled();
		} else {
			expect(selection).toHaveBeenCalledWith(6, 6);
			expect(focus).toHaveBeenCalledWith({ preventScroll: true });
		}
	});

	it.each(['unchanged', 'edited', 'revision'])(
		'preserves the draft and caret when %s',
		async (reason) => {
			const { adapter, start, finish, notifications, focus, selection } = fixture;
			start();
			if (reason === 'edited') adapter.text = 'edited';
			if (reason === 'revision') adapter.revise();
			await finish(reason === 'unchanged' ? 'original' : 'better');
			expect(adapter.text).toBe(reason === 'edited' ? 'edited' : 'original');
			expect(notifications.info).toHaveBeenCalledWith(
				reason === 'unchanged'
					? m.prompt_refinement_unchanged()
					: m.prompt_refinement_draft_changed(),
			);
			expect(focus).toHaveBeenCalledOnce();
			expect(selection).not.toHaveBeenCalled();
		},
	);

	it('rejects a result for a different target', async () => {
		fixture.start();
		fixture.retarget();
		await fixture.finish();
		expect(fixture.adapter.text).toBe('original');
		if (owner === 'new chat')
			expect(fixture.notifications.info).toHaveBeenCalledWith(m.prompt_refinement_draft_changed());
		else expect(fixture.notifications.info).not.toHaveBeenCalled();
	});

	it('applies the owner block policy after dispatch', async () => {
		fixture.start();
		fixture.block();
		await fixture.finish();
		expect(fixture.adapter.text).toBe(owner === 'snippet' ? 'better' : 'original');
	});

	it('only suppresses stale failures for a replaced snippet form', async () => {
		fixture.start();
		fixture.retarget();
		fixture.pending.reject(new Error('failed'));
		await fixture.pending.promise.catch(() => undefined);
		await tick();
		await tick();
		const expected = owner === 'snippet' ? 0 : 1;
		expect(fixture.notifications.error).toHaveBeenCalledTimes(expected);
		expect(fixture.focus).toHaveBeenCalledTimes(expected);
	});

	it('reports failure and restores focus', async () => {
		fixture.start();
		fixture.pending.reject(new Error('failed'));
		await vi.waitFor(() => expect(fixture.focus).toHaveBeenCalledOnce());
		expect(fixture.notifications.error).toHaveBeenCalledWith(m.prompt_refinement_error_failed());
		expect(fixture.adapter.text).toBe('original');
	});

	it('cancels on Escape and restores focus to the inline field', async () => {
		const { adapter, transientLayers, textarea } = fixture;
		fixture.start();
		const layer = fixture.attachLayer();
		const prefix =
			owner === 'queue'
				? 'queued-input-refinement'
				: owner === 'snippet'
					? 'snippet-template-refinement'
					: 'prompt-refinement';
		expect(layer.id.startsWith(prefix + '-')).toBe(true);
		expect(transientLayers.topVisibleKind()).toBe('prompt-transform');
		expect(transientLayers.handleEscape(new KeyboardEvent('keydown', { key: 'Escape' }))).toBe(
			true,
		);
		expect(vi.mocked(refinePrompt).mock.calls[0][1]?.signal?.aborted).toBe(true);
		await fixture.finish();
		expect(document.activeElement).toBe(textarea);
		expect(adapter.text).toBe('original');
		expect(fixture.notifications.info).not.toHaveBeenCalled();
	});

	it.each(['button', 'destroy'])(
		'cancels via %s with the expanded editor open and ignores late results',
		async (action) => {
			const { controller, adapter } = fixture;
			adapter.open();
			fixture.start();
			if (action === 'button') controller.handleAction();
			else controller.destroy();
			expect(vi.mocked(refinePrompt).mock.calls[0][1]?.signal?.aborted).toBe(true);
			await fixture.finish();
			expect(adapter.requests()).toBe(action === 'destroy' ? 0 : 1);
			expect(adapter.text).toBe('original');
			expect(fixture.notifications.info).not.toHaveBeenCalled();
		},
	);

	it.each(['resolve', 'reject'])(
		'ignores a settled request after destruction (%s)',
		async (outcome) => {
			const { controller, adapter, pending, notifications, focus } = fixture;
			fixture.start();
			if (outcome === 'resolve') pending.resolve({ success: true, refinedPrompt: 'better' });
			else pending.reject(new Error('failed'));
			await Promise.resolve();
			if (controller.pending) await Promise.resolve();
			expect(controller.pending).toBe(false);
			controller.destroy();
			await tick();
			await tick();
			expect(adapter.text).toBe('original');
			if (adapter.composer) expect(adapter.composer.queueDraftSave).not.toHaveBeenCalled();
			expect(notifications.info).not.toHaveBeenCalled();
			expect(notifications.error).not.toHaveBeenCalled();
			expect(focus).not.toHaveBeenCalled();
			expect(adapter.requests()).toBe(0);
		},
	);

	it('ignores a queued layer focus restoration after destruction', () => {
		fixture.start();
		const layer = fixture.attachLayer();
		fixture.controller.destroy();
		fixture.adapter.open();
		layer.restoreFocus();
		expect(fixture.adapter.requests()).toBe(0);
		expect(fixture.focus).not.toHaveBeenCalled();
	});

	it('skips inline focus when destroyed during the tick', async () => {
		fixture.start();
		fixture.controller.cancel();
		fixture.controller.destroy();
		await fixture.finish();
		expect(fixture.focus).not.toHaveBeenCalled();
	});
});

it.each(['queue', 'new chat'] as const)(
	'keeps the %s draft when only its identity changes',
	async (owner) => {
		const fixture = setup(owner);
		try {
			fixture.start();
			if (owner === 'queue') fixture.changeChat();
			else fixture.changeAgent();
			await fixture.finish();
			expect(fixture.adapter.text).toBe('original');
			expect(fixture.notifications.info).toHaveBeenCalledWith(m.prompt_refinement_draft_changed());
		} finally {
			fixture.dispose();
		}
	},
);

it.each(['hidden inline field', 'unpresented expanded editor', 'different selected chat'])(
	'preserves composer focus (%s)',
	async (scenario) => {
		const fixture = setup('composer');
		try {
			const { adapter } = fixture;
			if (!('options' in adapter) || !adapter.options) throw new Error('Expected composer options');
			if (scenario === 'unpresented expanded editor') adapter.open();
			fixture.start();
			if (scenario === 'different selected chat') {
				adapter.options.sessions.selectedChatId = 'other';
			} else {
				adapter.options.visible = false;
				adapter.options.presented = scenario !== 'unpresented expanded editor';
			}
			await fixture.finish();
			expect(fixture.focus).not.toHaveBeenCalled();
			expect(fixture.selection).not.toHaveBeenCalled();
			expect(adapter.requests()).toBe(0);
		} finally {
			fixture.dispose();
		}
	},
);
