import { untrack } from 'svelte';
import {
	getComposerState,
	getChatSessions,
	getExecutors,
	getNotifications,
	getPreambles,
	getChatPreambleSelectionInvalidationHub,
} from '$lib/context';
import * as m from '$lib/paraglide/messages.js';
import { parseSnippetCommand } from '$lib/chat/composer/slash-commands.js';
import type { ComposerSnippetController, ScriptCommandContext } from '$lib/chat/composer/composer-snippet-controller.js';
import type { SnippetPaletteTriggerState } from '$lib/chat/composer/snippet-palette-trigger-state.svelte.js';
import type { AttachedPreambleProblem } from './AttachedPreambleChips.svelte';
import type { PromptComposerProps } from './prompt-composer-props.js';
import { ChatPreambleSelectionController } from '$lib/preambles/chat-selection-controller.svelte.js';
import { preambleScriptKind } from '$lib/components/preambles/preamble-kind.js';
import { projectDraftSelection } from '$lib/preambles/selection-projection.js';
import { scriptName, selectableScripts, type SelectableScript } from '$lib/snippets/selectable-snippet.js';
import { preambleCatalogId } from '$shared/preambles';

interface Options extends Pick<PromptComposerProps, 'transcriptViewId' | 'scriptPermission'> {
	readonly conversationInput: boolean;
	readonly palette: SnippetPaletteTriggerState;
	readonly snippetExpansion: Pick<ComposerSnippetController<unknown>, 'removeTrigger'>;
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

	readonly #target = $derived.by(() => {
		const { transcriptViewId } = this.#options;
		const chatId = this.#sessions.selectedChatId;
		return chatId && transcriptViewId ? { chatId, transcriptViewId } : null;
	});
	readonly #executorId = $derived(this.#sessions.selectedChat?.executorId ?? 'local');
	readonly #projectPath = $derived(this.#sessions.selectedChat?.projectPath ?? '');
	readonly available = $derived.by(
		() =>
			this.#options.conversationInput &&
			!!this.#target &&
			this.#sessions.selectedChat?.status === 'running' &&
			this.#executors.supportsScripts(this.#executorId),
	);
	readonly attached = $derived(
		this.#composer.preambles.map(({ id, name }) => {
			const entry = this.#catalog.snapshot?.preambles.find((item) => item.id === id);
			return { id, name: entry ? scriptName(entry.title) : name, script: true };
		}),
	);
	readonly #scripts = $derived(
		this.available
			? selectableScripts(this.#catalog.preambles, this.#projectPath, this.#executorId)
			: [],
	);
	readonly #active = $derived(
		(this.#selection.projection?.eligiblePreambles ?? []).map(({ id, title }) => {
			const { preambles } = this.#catalog;
			const script = preambleScriptKind(preambles, id) === true;
			const name = preambles.find((item) => item.id === preambleCatalogId(id))?.title ?? title;
			return { id, name: script ? scriptName(name) : name, script };
		}),
	);
	readonly #chosen = $derived([
		...this.#active,
		...this.attached.filter(
			(item) => !this.#active.some((entry) => preambleCatalogId(entry.id) === item.id),
		),
	]);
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
			canonicalProjectPath: this.#projectPath,
			executorId: this.#executorId,
		}).rows.filter((row) => row.reason);
		if (!unavailable.length) return null;
		return {
			ids: unavailable.map((row) => row.id),
			text: unavailable.some((row) => row.reason === 'missing')
				? m.preamble_selection_status_missing()
				: m.preamble_selection_status_out_of_scope(),
		};
	});

	constructor(options: Options) {
		this.#options = options;
		const { palette } = options;
		const inUse = $derived(palette.isOpen || this.removing);
		$effect(() => {
			if (this.#target && inUse) return () => this.#selection.close();
		});
		$effect(() => {
			if (!this.available || !this.#target || !palette.isOpen) return;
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

	get paletteScripts() {
		if (!this.available) return undefined;
		const { status, error } = this.#selection;
		return {
			items: status === 'ready' ? this.#scripts : [],
			loading: status === 'loading' || status === 'idle',
			error,
			removalDisabled: status !== 'ready',
			has: this.#has,
			chosen: this.#chosen,
			onAttach: this.#pick,
			onRemove: this.#remove,
		};
	}

	get scriptTarget(): ScriptCommandContext | undefined {
		if (!this.available) return undefined;
		return {
			palette: this.#options.palette,
			scripts: () => this.#scripts,
			add: this.#add,
		};
	}

	detach(id: string): void {
		const chip = this.#composer.preambles.find(item => item.id === id);
		if (!chip) return;
		if (chip.sent) void this.#remove(id);
		else this.#composer.removePreamble(this.#sessions.selectedChatId ?? '', chip);
	}

	#has = (id: string): boolean =>
		this.attached.some((item) => item.id === id) ||
		this.#selection.draftIds.some((entry) => preambleCatalogId(entry) === id);

	#add = ({ id, shortName: name }: SelectableScript): void => {
		if (!this.attached.some(item => item.id === id)) this.#composer.preambles = [...this.#composer.preambles, { id, name }];
	};

	#pick = (script: SelectableScript): boolean => {
		if (!this.#has(script.id)) this.#add(script);
		return !this.#options.snippetExpansion.removeTrigger(this.#options.palette);
	};

	async #loadSelection(): Promise<boolean> {
		const selection = this.#selection;
		const target = this.#target;
		if (!target) return false;
		await selection.open(target);
		if (selection.target !== target) return false;
		if (selection.error && !this.#options.palette.isOpen)
			this.#notifications.error(selection.error);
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
		const fromChip = !this.#options.palette.isOpen;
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
			if (this.#options.palette.isOpen) await this.#loadSelection();
		} finally {
			if (fromChip) this.removing = false;
		}
	};
}
