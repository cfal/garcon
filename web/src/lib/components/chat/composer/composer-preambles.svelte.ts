import { tick, untrack } from 'svelte';
import {
	getComposerState,
	getChatSessions,
	getExecutors,
	getNotifications,
	getPreambles,
	getChatPreambleSelectionInvalidationHub,
	getAppShell,
	getTransientLayers,
} from '$lib/context';
import * as m from '$lib/paraglide/messages.js';
import { parseSnippetCommand } from '$lib/chat/composer/slash-commands.js';
import { ComposerSnippetController } from '$lib/chat/composer/composer-snippet-controller.js';
import { applySnippetTriggerReplacement } from '$lib/chat/composer/snippet-trigger.js';
import { transientLayerAttachment } from '$lib/workspace/transient-layer-action.js';
import { allocateTransientLayerId } from '$lib/workspace/transient-layer-id.js';
import type { AttachedPreambleProblem } from './AttachedPreambleChips.svelte';
import type { PromptComposerProps } from './prompt-composer-props.js';
import type { PromptComposerProjectState } from './prompt-composer-project-state.svelte.js';
import type { PromptComposerUiState } from './prompt-composer-state.svelte.js';
import { ChatPreambleSelectionController } from '$lib/preambles/chat-selection-controller.svelte.js';
import { projectDraftSelection } from '$lib/preambles/selection-projection.js';
import type { PaletteItem } from '$lib/snippets/selectable-snippet.js';
import { preambleCatalogId } from '$shared/preambles';

interface Options extends Pick<PromptComposerProps, 'transcriptViewId' | 'scriptPermission'> {
	readonly conversationInput: boolean;
	readonly ui: PromptComposerUiState;
	readonly projectState: PromptComposerProjectState;
	readonly getExecutionKey: () => string;
	readonly isTransformPending: () => boolean;
	readonly getTextarea: () => HTMLTextAreaElement | undefined;
	readonly isActive: () => boolean;
	readonly updateDraft: (text: string) => void;
	readonly returnFocus: () => void;
}

export class ComposerPreambles {
	readonly #composer = getComposerState();
	readonly #sessions = getChatSessions();
	readonly #executors = getExecutors();
	readonly #notifications = getNotifications();
	readonly #catalog = getPreambles();
	readonly #selection = new ChatPreambleSelectionController({
		hub: getChatPreambleSelectionInvalidationHub(),
	});
	readonly #options: Options;
	readonly #appShell = getAppShell();
	readonly #transientLayers = getTransientLayers();
	readonly expansion: ComposerSnippetController<
		ReturnType<PromptComposerProjectState['snippetContext']>
	>;
	readonly layer: ReturnType<typeof transientLayerAttachment>;

	readonly #target = $derived.by(() => {
		const { transcriptViewId } = this.#options;
		const chatId = this.#sessions.selectedChatId;
		return chatId && transcriptViewId ? { chatId, transcriptViewId } : null;
	});
	readonly available = $derived.by(
		() =>
			this.#options.conversationInput &&
			!!this.#target &&
			this.#sessions.selectedChat?.status === 'running' &&
			this.#executors.supportsScripts(this.#sessions.selectedChat.executorId ?? 'local'),
	);
	readonly attached = $derived(
		this.#composer.preambles.map(({ id, name }) => {
			const entry = this.#catalog.snapshot?.preambles.find((item) => item.id === id);
			return { id, name: entry?.title ?? name };
		}),
	);
	readonly problem = $derived.by((): AttachedPreambleProblem | null => {
		const { scriptPermission } = this.#options;
		const ids = this.attached.map((item) => item.id);
		if (!ids.length) return null;
		if (!this.available || scriptPermission?.ceiling?.enabled === false) {
			return { ids, text: m.chat_composer_scripts_off_executor() };
		}
		if (scriptPermission?.value === 'off') {
			const run = () => scriptPermission.onChange('executor');
			return {
				ids,
				text: m.chat_composer_scripts_off(),
				action: { label: m.chat_composer_scripts_turn_on(), run },
			};
		}
		if (!this.#catalog.hasLoaded) return null;
		const unavailable = projectDraftSelection({
			draftIds: ids,
			savedProjection: null,
			catalog: this.#catalog,
		}).filter((row) => row.missing);
		if (!unavailable.length) return null;
		return {
			ids: unavailable.map((row) => row.id),
			text: m.preamble_selection_status_missing(),
		};
	});

	constructor(options: Options) {
		this.#options = options;
		const palette = options.ui.snippetPalette;
		this.expansion = new ComposerSnippetController({
			preambles: this.#catalog,
			notifications: this.#notifications,
			getExecutionKey: options.getExecutionKey,
			isConversationInput: () => options.conversationInput,
			isTransformPending: options.isTransformPending,
			getText: () => this.#composer.inputText,
			getSelection: () => {
				const textarea = options.getTextarea();
				return textarea ? { start: textarea.selectionStart, end: textarea.selectionEnd } : null;
			},
			hasProjectPath: () => Boolean(options.projectState.target?.projectPath.trim()),
			getLocalChatId: () => this.#sessions.selectedChat?.id ?? '',
			buildServerContext: () => {
				const operation = options.projectState.snippetContext();
				return { requestContext: operation.context, prepared: operation };
			},
			matchesServerContext: (prepared, response) =>
				options.projectState.matchesSnippetContext(prepared, response),
			onMissingProjectPath: () =>
				this.#notifications.error(m.chat_new_chat_errors_project_path_required()),
			beforeExpand: () => {
				options.ui.closeSlashMenu();
				options.ui.closeFileMenu();
				this.#composer.isDragActive = false;
			},
			onExpanded: async (text, caret) => {
				options.updateDraft(text);
				options.ui.closeSlashMenu();
				await this.#settleCaret(caret);
			},
			onSettled: () => this.#settleCaret(),
		});
		this.layer = transientLayerAttachment({
			registry: this.#transientLayers,
			id: allocateTransientLayerId('snippet-expansion'),
			kind: 'prompt-transform',
			modality: 'nonmodal',
			onEscape: () => {
				this.expansion.cancel();
				return true;
			},
			restoreFocus: options.returnFocus,
		});

		let previousProjectPath = this.#sessions.selectedChat?.projectPath ?? null;
		$effect(() => {
			const projectPath = this.#sessions.selectedChat?.projectPath ?? null;
			if (projectPath === previousProjectPath) return;
			previousProjectPath = projectPath;
			this.expansion.cancel();
		});
		const inUse = $derived(palette.isOpen || this.removing);
		$effect(() => {
			if (this.#target && inUse) return () => this.#selection.close();
		});
		$effect(() => {
			if (!this.#options.conversationInput || !this.#target || !palette.isOpen) return;
			untrack(() => {
				if (!this.#selection.target) void this.#loadSelection();
			});
		});
		$effect(() => {
			if (this.attached.length && this.#catalog.status === 'idle')
				void this.#catalog.loadInBackground();
		});
	}

	removing = $state(false);

	get canSubmit(): boolean {
		if (this.removing) return false;
		return (
			!this.attached.length ||
			(this.#options.conversationInput &&
				parseSnippetCommand(this.#composer.inputText).kind === 'valid') ||
			(!this.problem &&
				this.#catalog.status !== 'loading' &&
				!this.#options.scriptPermission?.disabled)
		);
	}

	get selectionCount(): number | undefined {
		return this.#selection.status === 'ready' ? this.#selection.draftIds.length : undefined;
	}

	get paletteProps() {
		const ui = this.#options.ui;
		return {
			open: ui.snippetPalette.isOpen,
			onOpenChange: (nextOpen: boolean) => {
				if (nextOpen) return ui.snippetPalette.reopen();
				ui.snippetPalette.hide();
				this.expansion.cancelRequest();
			},
			initialQuery: ui.snippetPalette.initialQuery,
			words: ui.snippetPalette.trigger?.words,
			interactionKey: this.#options.projectState.snippetInteractionKey,
			contextHint: this.#sessions.selectedChat?.projectPath.trim()
				? null
				: m.snippets_palette_context_hint(),
			onlyPrompts: !this.#options.conversationInput,
			thisChatCount: this.selectionCount,
			scriptAttach: this.available
				? { onAttach: this.#attachScript, inSelection: this.#selected }
				: undefined,
			onThisChat: this.#openThisChat,
			onInsert: (item: PaletteItem, argumentsText: string) =>
				this.expansion.insertFromPalette(ui.snippetPalette, item, argumentsText),
			onCancelled: () => {
				const caret = ui.snippetPalette.trigger?.end;
				ui.snippetPalette.dismiss();
				void this.#settleCaret(caret);
			},
			onReturnFocus: this.#options.returnFocus,
			onOpenLibrary: this.#openLibrary,
			onEditItem: this.#editItem,
		};
	}

	handleCommand(): boolean {
		if (!this.#options.conversationInput) return false;
		const command = parseSnippetCommand(this.#composer.inputText);
		if (command.kind === 'invalid') {
			this.#notifications.error(m.prompts_command_alias_required());
			return true;
		}
		if (command.kind === 'valid') {
			this.#options.returnFocus();
			void this.expansion.expandInvocation(command, {
				palette: this.#options.ui.snippetPalette,
				attachScript: this.available ? this.#add : undefined,
			});
			return true;
		}
		return false;
	}

	#openLibrary = (): void => {
		this.#options.ui.snippetPalette.dismiss();
		this.#appShell.openPreambles(() => this.#appShell.requestComposerFocus());
	};

	#editItem = (item: PaletteItem): void => {
		this.#options.ui.snippetPalette.dismiss();
		this.#appShell.openPreambles(() => this.#appShell.requestComposerFocus(), item.id);
	};

	#openThisChat = (): void => {
		const chatId = this.#sessions.selectedChatId;
		const viewId = this.#options.transcriptViewId;
		if (!chatId || !viewId) return;
		const ui = this.#options.ui;
		const trigger = ui.snippetPalette.trigger;
		const caret = trigger?.end ?? this.#options.getTextarea()?.selectionStart;
		ui.snippetPalette.dismiss();
		this.#appShell.openChatPreambleSelection(chatId, viewId, (saved, selectedIds) => {
			void (async () => {
				this.#options.returnFocus();
				if (saved) {
					if (selectedIds && this.#composer.preambles.length) {
						const selected = new Set(selectedIds.map((entry) => preambleCatalogId(entry)));
						const remaining = this.#composer.preambles.filter(
							(item) => item.sent || !selected.has(item.id),
						);
						if (remaining.length !== this.#composer.preambles.length) {
							this.#composer.preambles = remaining;
						}
					}
					if (trigger) {
						const replacement = applySnippetTriggerReplacement(
							this.#composer.inputText,
							trigger,
							trigger.words ?? '',
						);
						this.#options.updateDraft(replacement.text);
						await this.#settleCaret(replacement.caret);
						return;
					}
				}
				await this.#settleCaret(caret);
			})();
		});
	};

	async #settleCaret(caret?: number): Promise<void> {
		await tick();
		if (!this.#options.isActive()) return;
		const textarea = this.#options.getTextarea();
		if (textarea && caret !== undefined) textarea.setSelectionRange(caret, caret);
	}

	detach(id: string): void {
		const chip = this.#composer.preambles.find(item => item.id === id);
		if (!chip) return;
		if (chip.sent) void this.#remove(id);
		else this.#composer.removePreamble(this.#sessions.selectedChatId ?? '', chip);
	}

	#selected = (id: string): boolean =>
		this.#selection.draftIds.some((entry) => preambleCatalogId(entry) === id);

	#add = ({ id, title: name }: PaletteItem): void => {
		if (!this.attached.some((item) => item.id === id))
			this.#composer.preambles = [...this.#composer.preambles, { id, name }];
	};

	#attachScript = (script: PaletteItem): void => {
		if (!this.available) return;
		if (!this.#selected(script.id)) this.#add(script);
		this.expansion.removeTrigger(this.#options.ui.snippetPalette);
	};

	async #loadSelection(): Promise<boolean> {
		const selection = this.#selection;
		const target = this.#target;
		if (!target) return false;
		await selection.open(target);
		if (selection.target !== target) return false;
		if (selection.error) this.#notifications.error(selection.error);
		return selection.status === 'ready';
	}

	#remove = async (id: string): Promise<void> => {
		const selection = this.#selection;
		const target = this.#target;
		if (!target || this.removing) return;
		const chip = this.#composer.preambles.find(item => item.id === preambleCatalogId(id));
		const removeChip = () => {
			if (chip) this.#composer.removePreamble(target.chatId, chip);
		};
		const fromChip = !this.#options.ui.snippetPalette.isOpen;
		if (fromChip) this.removing = true;
		try {
			if (selection.status !== 'ready' && !(await this.#loadSelection())) return;
			const selected = selection.draftIds.find(
				(entry) => entry === id || preambleCatalogId(entry) === id,
			);
			if (!selected) return removeChip();
			selection.remove(selected);
			const saved = await selection.save((warning) => {
				removeChip();
				if (warning) this.#notifications.error(warning);
			});
			if (saved || selection.target !== target) return;
			if (selection.partialWarning?.committed !== true) {
				this.#notifications.error(
					selection.error ?? selection.partialWarning?.message ?? m.preamble_selection_conflict(),
				);
			}
			if (this.#options.ui.snippetPalette.isOpen) await this.#loadSelection();
		} finally {
			if (fromChip) this.removing = false;
		}
	};
}
