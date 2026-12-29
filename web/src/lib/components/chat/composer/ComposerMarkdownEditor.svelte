<script lang="ts">
	import { onMount } from 'svelte';
	import { Editor, resolveFocusPosition, type JSONContent } from '@tiptap/core';
	import { EditorState, Selection, TextSelection } from '@tiptap/pm/state';
	import { closeHistory } from '@tiptap/pm/history';
	import { Placeholder } from '@tiptap/extensions/placeholder';
	import './composer-markdown-base.css';
	import { composerMarkdownCodec } from './composer-markdown-codec.js';
	import { composerMarkdownEditorExtensions } from './composer-markdown-extensions.js';
	import { composerMarkdownTableInput } from './composer-markdown-table-input.js';
	import {
		composerMarkdownCaretMarks,
		type ComposerMarkdownCaretMarks,
	} from './composer-markdown-caret-marks.js';
	import { composerMarkdownEmptyMarks } from './composer-markdown-empty-marks.js';
	import { composerMarkdownNewline } from './composer-markdown-newline.js';
	import { ComposerMarkdownCache } from './composer-markdown-cache.js';
	import {
		exceedsComposerMarkdownNodeLimit,
		MAX_COMPOSER_MARKDOWN_LENGTH,
	} from './composer-markdown-limits.js';
	import * as m from '$lib/paraglide/messages.js';
	import { createRandomId } from '$lib/utils/random-id.js';
	import type {
		ComposerMarkdownDocument,
		ComposerMarkdownPasteRequest,
	} from './composer-markdown-parser.js';
	import type { ComposerMarkdownMention } from './prompt-composer-markdown-controller.js';
	import type { ComposerCaretEndTarget } from './prompt-composer-focus-delivery.svelte.js';
	import {
		findFileMentionTrigger,
		formatFileMentionPath,
	} from '$lib/chat/composer/file-mentions.js';
	import { findSnippetTrigger } from '$lib/chat/composer/snippet-trigger.js';
	import { findSlashCommandTrigger } from '$lib/chat/composer/slash-commands.js';
	import {
		joinComposerMarkdownBlocks,
		planComposerMarkdownBlocks,
		type ComposerMarkdownBlock,
	} from './composer-markdown-blocks.js';
	import { isAppleTouchWebKit } from '$lib/layout/apple-touch-webkit.js';

	type DocumentNode = Editor['state']['doc'];

	interface PmInputInternal {
		lastIOSEnter?: number;
		lastIOSEnterFallbackTimeout?: number | null;
		composing?: boolean;
		composingTimeout?: number;
		compositionNode?: unknown;
		compositionPendingChanges?: number;
		compositionID?: number;
		compositionNodes?: Array<{ markParentsDirty(): void }>;
		compositionEndedAt?: number;
	}

	interface PmDomObserverInternal {
		observer?: { takeRecords(): unknown[] } | null;
		queue?: unknown[];
		flushingSoon?: number;
		stop?: () => void;
		start?: () => void;
		flush?: () => void;
		forceFlush?: () => void;
	}

	interface PmInternals {
		input?: PmInputInternal;
		domObserver?: PmDomObserverInternal;
		docView?: { markDirty(from: number, to: number): void } | null;
		markCursor?: unknown;
	}

	function pmInternals(view: Editor['view']): PmInternals {
		return view as Editor['view'] & PmInternals;
	}

	let {
		document: documentContent,
		sources,
		selection: initialSelection,
		selectionMarks,
		readOnly,
		disableAutocorrect = false,
		pendingSwitch = false,
		onSwitchBufferChange = () => {},
		onPendingCompositionChange = () => {},
		placeholder = m.chat_composer_reply_placeholder(),
		allowFileMentions = true,
		snippetTrigger,
		onChange,
		onSourceAction,
		onSnippet,
		onComposerKeydown,
		onCompletionKeydown,
		onReady,
		onMention,
		onLargePaste,
		onMarkdownPaste,
		onOverflow,
	}: {
		document: JSONContent;
		sources: (string | null)[];
		selection?: number;
		selectionMarks?: JSONContent['marks'];
		readOnly: boolean;
		disableAutocorrect?: boolean;
		pendingSwitch?: boolean;
		onSwitchBufferChange?: (buffer: string) => void;
		onPendingCompositionChange?: (active: boolean) => void;
		placeholder?: string;
		allowFileMentions?: boolean;
		snippetTrigger: string;
		onChange: (source: string) => void;
		onSourceAction: (text: string, caret: number) => void;
		onSnippet: (text: string, caret: number) => boolean;
		onComposerKeydown: (event: KeyboardEvent) => void;
		onCompletionKeydown: (event: KeyboardEvent) => boolean;
		onReady: (target: HTMLElement) => void;
		onMention: (mention: ComposerMarkdownMention | null) => void;
		onLargePaste: (request: ComposerMarkdownPasteRequest) => void;
		onMarkdownPaste: (
			source: string,
			caret: number,
			apply: (parsed: ComposerMarkdownDocument) => void,
		) => void;
		onOverflow: (source: string) => void;
	} = $props();
	let container: HTMLDivElement;
	let editor = $state.raw<Editor | null>(null);
	let appliedDocument: JSONContent | undefined;
	let replaceDocumentInPlace: ((next: ComposerMarkdownDocument) => void) | undefined;
	let appliedViewOptions: typeof viewOptions | undefined;
	const viewOptions = $derived({
		disableAutocorrect,
		editable: !readOnly,
		placeholder,
		label: m.chat_composer_formatted_markdown(),
	});
	const caretMarksRef: { current: ComposerMarkdownCaretMarks | undefined } = { current: undefined };
	onMount(() => {
		appliedViewOptions = viewOptions;
		const appleTouchWebKit = isAppleTouchWebKit();
		let lastCompositionEndAt: number | null = null;
		let ownedCompositionActive = false;
		let foreignCompositionActive = false;
		let compositionNotifyTimer: ReturnType<typeof setTimeout> | null = null;
		let foreignCompositionPaused = false;
		const clearPmCompositionEndedAt = (view: Editor['view']): void => {
			const input = pmInternals(view).input;
			if (input) input.compositionEndedAt = -2e8;
		};
		const cancelCompositionNotify = () => {
			if (compositionNotifyTimer !== null) clearTimeout(compositionNotifyTimer);
			compositionNotifyTimer = null;
		};
		const resetPmCompositionState = (view: Editor['view']): void => {
			const internals = pmInternals(view);
			const input = internals.input;
			if (input) {
				if (input.lastIOSEnterFallbackTimeout != null && input.lastIOSEnterFallbackTimeout !== -1) {
					clearTimeout(input.lastIOSEnterFallbackTimeout);
				}
				input.lastIOSEnterFallbackTimeout = -1;
				input.lastIOSEnter = 0;
				if (input.composingTimeout != null && input.composingTimeout !== -1) {
					clearTimeout(input.composingTimeout);
				}
				input.composingTimeout = -1;
				input.composing = false;
				input.compositionNode = null;
				input.compositionPendingChanges = 0;
				input.compositionID = (input.compositionID ?? 0) + 1;
				while (input.compositionNodes?.length) {
					input.compositionNodes.pop()?.markParentsDirty();
				}
				input.compositionEndedAt = -2e8;
			}
			internals.markCursor = null;
		};
		const discardDomRecords = (view: Editor['view']): void => {
			const domObserver = pmInternals(view).domObserver;
			if (!domObserver) return;
			domObserver.observer?.takeRecords();
			if (Array.isArray(domObserver.queue)) domObserver.queue.length = 0;
			if (domObserver.flushingSoon != null && domObserver.flushingSoon > -1) {
				clearTimeout(domObserver.flushingSoon);
			}
			domObserver.flushingSoon = -1;
		};
		const pauseDomObserver = (view: Editor['view']): void => {
			foreignCompositionPaused = true;
			pmInternals(view).domObserver?.stop?.();
			discardDomRecords(view);
		};
		const resumeDomObserver = (view: Editor['view']): void => {
			if (!foreignCompositionPaused) return;
			foreignCompositionPaused = false;
			discardDomRecords(view);
			const domObserver = pmInternals(view).domObserver;
			domObserver?.start?.();
			domObserver?.flush?.();
		};
		const discardForeignComposition = (view: Editor['view']): void => {
			resetPmCompositionState(view);
			discardDomRecords(view);
			const { docView } = pmInternals(view);
			if (docView) {
				docView.markDirty(0, view.state.doc.content.size);
				view.updateState(view.state);
			}
			pauseDomObserver(view);
		};
		const handlePendingSwitchEnter = (view: Editor['view'], event: KeyboardEvent): boolean => {
			onComposerKeydown(event);
			if (event.defaultPrevented) return true;
			event.preventDefault();
			if (readOnly || event.ctrlKey || event.altKey || event.metaKey) return true;
			const hardBreak = view.state.schema.nodes.hardBreak;
			if (hardBreak) {
				view.dispatch(view.state.tr.replaceSelectionWith(hardBreak.create()).scrollIntoView());
			}
			return true;
		};
		const extensions = composerMarkdownEditorExtensions();
		const cache = new ComposerMarkdownCache(composerMarkdownCodec.serialize);
		let original: readonly DocumentNode[] = [];
		let originalSources: (string | null)[] = [];
		const sourceHistory = new WeakMap<
			DocumentNode['content'],
			{ original: readonly DocumentNode[]; sources: (string | null)[] }
		>();
		const rememberSource = (doc: DocumentNode) => {
			sourceHistory.set(doc.content, { original, sources: originalSources });
		};
		const adoptSource = (doc: DocumentNode, nextSources: (string | null)[]) => {
			original = doc.children;
			originalSources =
				nextSources.length === original.length ? nextSources : original.map(() => null);
			rememberSource(doc);
		};
		const blocks = (doc: DocumentNode): ComposerMarkdownBlock<DocumentNode>[] =>
			planComposerMarkdownBlocks(
				original,
				originalSources,
				doc.children,
				(a, b) => a === b || a.eq(b),
			);
		let mentionOpen = false;
		const blockText = (block: DocumentNode) =>
			block.textBetween(0, block.content.size, undefined, (leaf) =>
				leaf.type.name === 'hardBreak' ? '\n' : '\ufffc',
			);
		const serialize = (doc: DocumentNode) =>
			joinComposerMarkdownBlocks(blocks(doc), original.length, (nodes) => cache.run(nodes));
		const sourceMarker = (prefix: string) => `${prefix}${createRandomId().replaceAll('-', '')}`;
		const snippetSource = (current: Editor): { text: string; caret: number } | null => {
			const { selection } = current.state;
			const head = selection.$from;
			if (
				!selection.empty ||
				!head.parent.isTextblock ||
				current.view.composing ||
				!findSnippetTrigger(blockText(head.parent), head.parentOffset, snippetTrigger)
			)
				return null;
			const marker = sourceMarker('garconSnippet');
			const marked = serialize(current.state.tr.insertText(marker).doc);
			const caret = marked.indexOf(marker);
			if (caret < 0) return null;
			return { text: marked.slice(0, caret) + marked.slice(caret + marker.length), caret };
		};
		const reportMention = (current: Editor) => {
			if (pendingSwitch) {
				if (mentionOpen) {
					mentionOpen = false;
					onMention(null);
				}
				return;
			}
			const { selection } = current.state;
			const head = selection.$from;
			const block = head.parent;
			const inCode = block.type.spec.code || head.marks().some((mark) => mark.type.name === 'code');
			const text = blockText(block);
			const trigger =
				allowFileMentions && current.isEditable && selection.empty && block.isTextblock && !inCode
					? findFileMentionTrigger(text, head.parentOffset)
					: null;
			if (!trigger) {
				if (mentionOpen) onMention(null);
				mentionOpen = false;
				return;
			}
			mentionOpen = true;
			const start = head.start();
			onMention({
				query: trigger.query,
				insert(path) {
					const after = text.slice(trigger.end);
					const lineEnd = after.startsWith('\n');
					const skipped = lineEnd ? 0 : (/^[ \t]*/.exec(after)?.[0].length ?? 0);
					current
						.chain()
						.insertContentAt(
							{ from: start + trigger.start, to: start + trigger.end + skipped },
							{ type: 'text', text: `@${formatFileMentionPath(path)}${lineEnd ? '' : ' '}` },
						)
						.focus()
						.run();
				},
			});
		};
		const applyMarkdownPaste = (parsed: ComposerMarkdownDocument) => {
			if (mountedEditor.isDestroyed || parsed.selection === undefined) return;
			mountedEditor.setEditable(true, false);
			const document = mountedEditor.schema.nodeFromJSON(parsed.document);
			const transaction = closeHistory(mountedEditor.state.tr).replaceWith(
				0,
				mountedEditor.state.doc.content.size,
				document.content,
			);
			transaction.setSelection(TextSelection.create(transaction.doc, parsed.selection));
			transaction.setStoredMarks(
				(parsed.selectionMarks ?? []).map((mark) => mountedEditor.schema.markFromJSON(mark)),
			);
			rememberSource(mountedEditor.state.doc);
			adoptSource(transaction.doc, parsed.sources);
			mountedEditor.view.dispatch(transaction);
			onReady(mountedEditor.view.dom);
			const boundary = closeHistory(mountedEditor.state.tr);
			if (mountedEditor.view.hasFocus()) boundary.scrollIntoView();
			mountedEditor.view.dispatch(boundary);
		};
		const insertText = (view: Editor['view'], text: string, position?: number) => {
			if (pendingSwitch) {
				view.dispatch(view.state.tr.insertText(text, position).scrollIntoView());
				return;
			}
			const head =
				position === undefined ? view.state.selection.$from : view.state.doc.resolve(position);
			let marks = head.marks();
			if (position === undefined) {
				const { selection, storedMarks } = view.state;
				marks =
					storedMarks ?? (selection.empty ? head.marks() : (head.marksAcross(selection.$to) ?? []));
			}
			let literal = marks.some((mark) => mark.type.name === 'code');
			for (let depth = head.depth; depth > 0; depth--) {
				const node = head.node(depth);
				if (
					node.type.spec.code ||
					node.type.name === 'tableCell' ||
					node.type.name === 'tableHeader'
				) {
					literal = true;
					break;
				}
			}
			if (!literal) {
				const marker = sourceMarker('garconClipboard');
				const marked = serialize(view.state.tr.insertText(marker, position).doc);
				const start = marked.indexOf(marker);
				if (start >= 0) {
					onMarkdownPaste(
						marked.replace(marker, () => text),
						start + text.length,
						applyMarkdownPaste,
					);
					return;
				}
			}
			if (serialize(view.state.doc).length + text.length <= MAX_COMPOSER_MARKDOWN_LENGTH) {
				view.dispatch(view.state.tr.insertText(text, position));
				return;
			}
			const marker = sourceMarker('garconClipboard');
			onLargePaste({
				blocks: blocks(view.state.tr.insertText(marker, position).doc).map((block) =>
					'nodes' in block ? { nodes: block.nodes.map((node) => node.toJSON()) } : block,
				),
				originalCount: original.length,
				marker,
				text,
			});
		};
		const mountedEditor: Editor = new Editor({
			element: container,
			injectCSS: false,
			extensions: [
				...extensions,
				composerMarkdownEmptyMarks,
				Placeholder.configure({ placeholder: () => viewOptions.placeholder }),
				composerMarkdownTableInput(composerMarkdownCodec.parse),
				composerMarkdownCaretMarks(caretMarksRef),
			],
			content: documentContent,
			editable: appliedViewOptions.editable,
			enablePasteRules: false,
			onUpdate: ({ editor: current }) => {
				if (pendingSwitch) {
					const buffer = current.state.doc.textBetween(
						0,
						current.state.doc.content.size,
						'\n',
						(leaf) => (leaf.type.name === 'hardBreak' ? '\n' : ''),
					);
					onSwitchBufferChange(buffer);
					return;
				}
				const { doc, selection } = current.state;
				const source = serialize(doc);
				if (source.length > MAX_COMPOSER_MARKDOWN_LENGTH || exceedsComposerMarkdownNodeLimit(doc)) {
					onOverflow(source);
					return;
				}
				const only = doc.childCount === 1 ? doc.firstChild : null;
				const sourceCommand =
					only?.type.name === 'paragraph' && only.textContent === source && !current.view.composing;
				if (
					sourceCommand &&
					selection.empty &&
					findSlashCommandTrigger(source, selection.$from.parentOffset)
				) {
					onSourceAction(source, selection.$from.parentOffset);
					return;
				}
				const snippet = snippetSource(current);
				if (!snippet || !onSnippet(snippet.text, snippet.caret)) onChange(source);
			},
			onTransaction: ({ editor: current, transaction }) => {
				const snapshot = sourceHistory.get(current.state.doc.content);
				if (snapshot) {
					original = snapshot.original;
					originalSources = snapshot.sources;
				} else {
					rememberSource(current.state.doc);
				}
				if (transaction.docChanged || mentionOpen) reportMention(current);
			},
			editorProps: {
				attributes: (): Record<string, string> => ({
					...(viewOptions.disableAutocorrect ? {
						autocorrect: 'off',
						autocapitalize: 'none',
						spellcheck: 'false',
						writingsuggestions: 'false',
					} : {}),
					role: 'textbox',
					tabindex: viewOptions.editable ? '0' : '-1',
					'aria-label': viewOptions.label,
					'aria-multiline': 'true',
				}),
				handleTextInput(view, from, to, text) {
					if (!pendingSwitch || readOnly || view.composing) return false;
					view.dispatch(view.state.tr.insertText(text, from, to).scrollIntoView());
					return true;
				},
				handleKeyDown(_view, event) {
					if (pendingSwitch) {
						if (event.isComposing || _view.composing || event.keyCode === 229) return true;
						if (event.key !== 'Enter') return onCompletionKeydown(event);
						return handlePendingSwitchEnter(_view, event);
					}
					if (readOnly && event.key === 'Enter') {
						event.preventDefault();
						return true;
					}
					if (event.isComposing || _view.composing || event.keyCode === 229) return false;
					if (onCompletionKeydown(event)) return true;
					if (event.key === 'Enter' && !event.isTrusted) {
						return mountedEditor.commands.command(composerMarkdownNewline);
					}
					onComposerKeydown(event);
					if (event.key === 'Enter' && !event.defaultPrevented) {
						return mountedEditor.commands.command(composerMarkdownNewline);
					}
					return event.defaultPrevented;
				},
				handleDOMEvents: {
					focus(view) {
						view.focus();
						return false;
					},
					compositionstart(view) {
						resumeDomObserver(view);
						cancelCompositionNotify();
						foreignCompositionActive = false;
						ownedCompositionActive = true;
						if (pendingSwitch) onPendingCompositionChange(true);
						return false;
					},
					compositionupdate(view, event) {
						if (foreignCompositionActive) {
							discardForeignComposition(view);
							event.preventDefault();
							return true;
						}
						return false;
					},
					compositionend(view, event) {
						if (appleTouchWebKit) lastCompositionEndAt = Date.now();
						if (foreignCompositionActive) {
							foreignCompositionActive = false;
							discardForeignComposition(view);
							resumeDomObserver(view);
							event.preventDefault();
							return true;
						}
						ownedCompositionActive = false;
						if (pendingSwitch) {
							cancelCompositionNotify();
							compositionNotifyTimer = setTimeout(() => {
								compositionNotifyTimer = null;
								if (!ownedCompositionActive) onPendingCompositionChange(false);
							}, 0);
						}
						return false;
					},
					beforeinput(view, event) {
						if (event.isComposing || event.inputType === 'insertCompositionText') {
							if (foreignCompositionActive) {
								pauseDomObserver(view);
								event.preventDefault();
								return true;
							}
							return false;
						}
						resumeDomObserver(view);
						return false;
					},
					pointerdown(view) {
						resumeDomObserver(view);
						return false;
					},
					keydown(view, event) {
						if (event.isComposing || view.composing) return true;
						if (event.keyCode === 229) {
							if (appleTouchWebKit && lastCompositionEndAt !== null) {
								lastCompositionEndAt = null;
								clearPmCompositionEndedAt(view);
							}
							return true;
						}
						resumeDomObserver(view);
						const appleEnter =
							appleTouchWebKit &&
							event.isTrusted &&
							event.cancelable &&
							event.key === 'Enter' &&
							event.keyCode === 13 &&
							!event.ctrlKey &&
							!event.altKey &&
							!event.metaKey;
						if (lastCompositionEndAt !== null) {
							if (appleEnter && Math.abs(Date.now() - lastCompositionEndAt) < 500) {
								lastCompositionEndAt = null;
								clearPmCompositionEndedAt(view);
								return true;
							}
							lastCompositionEndAt = null;
						}
						if (pendingSwitch && event.key === 'Enter') {
							if (event.isTrusted) return handlePendingSwitchEnter(view, event);
							return false;
						}
						if (!appleEnter) return false;
						if (readOnly) {
							event.preventDefault();
							return true;
						}
						pmInternals(view).domObserver?.forceFlush?.();
						if (onCompletionKeydown(event)) {
							event.preventDefault();
							return true;
						}
						onComposerKeydown(event);
						return event.defaultPrevented;
					},
					paste(view, event) {
						resumeDomObserver(view);
						event.preventDefault();
						const text = event.clipboardData?.getData('text/plain');
						if (!readOnly && text) insertText(view, text);
						return true;
					},
					drop(view, event) {
						resumeDomObserver(view);
						if (!readOnly && view.dragging) return false;
						event.preventDefault();
						const text = event.dataTransfer?.getData('text/plain');
						if (!readOnly && !event.dataTransfer?.files.length && text) {
							const position = view.posAtCoords({ left: event.clientX, top: event.clientY })?.pos;
							insertText(view, text, position);
						}
						return true;
					},
					click(_view, event) {
						if ((event.target as Element).closest('a')) event.preventDefault();
						return false;
					},
				},
			},
		});
		adoptSource(mountedEditor.state.doc, sources);
		const restored = mountedEditor.state.tr;
		const selection =
			initialSelection === undefined
				? resolveFocusPosition(restored.doc, 'end')
				: TextSelection.create(restored.doc, initialSelection);
		if (selection && (!selection.eq(restored.selection) || restored.storedMarks !== null))
			restored.setSelection(selection);
		if (selectionMarks)
			restored.setStoredMarks(
				selectionMarks.map((mark) => mountedEditor.schema.markFromJSON(mark)),
			);
		if (restored.selectionSet || restored.storedMarksSet) mountedEditor.view.dispatch(restored);
		caretMarksRef.current =
			initialSelection !== undefined && selectionMarks
				? { position: initialSelection, marks: selectionMarks, document: mountedEditor.state.doc }
				: undefined;
		appliedDocument = documentContent;
		replaceDocumentInPlace = (next) => {
			if (mountedEditor.isDestroyed) return;
			const view = mountedEditor.view;
			const hadFocus = view.hasFocus() || document.activeElement === view.dom;
			const nextDoc = mountedEditor.schema.nodeFromJSON(next.document);
			const selection =
				resolveFocusPosition(nextDoc, next.selection === undefined ? 'end' : next.selection) ??
				TextSelection.atStart(nextDoc);
			caretMarksRef.current =
				next.selection !== undefined && next.selectionMarks
					? { position: next.selection, marks: next.selectionMarks, document: nextDoc }
					: undefined;
			const nextState = EditorState.create({
				schema: view.state.schema,
				doc: nextDoc,
				selection,
				...(next.selectionMarks
					? {
							storedMarks: next.selectionMarks.map((mark) =>
								mountedEditor.schema.markFromJSON(mark),
							),
						}
					: {}),
				plugins: view.state.plugins,
			});
			adoptSource(nextDoc, next.sources);
			mentionOpen = false;
			onMention(null);

			const { docView } = pmInternals(view);
			const wasComposing = Boolean(view.composing || ownedCompositionActive);
			ownedCompositionActive = false;
			foreignCompositionActive = foreignCompositionActive || wasComposing;
			cancelCompositionNotify();
			resetPmCompositionState(view);
			discardDomRecords(view);
			if (wasComposing && docView) {
				docView.markDirty(0, view.state.doc.content.size);
			}

			view.updateState(nextState);
			if (wasComposing || foreignCompositionPaused) pauseDomObserver(view);
			else discardDomRecords(view);
			onReady(view.dom);
			if (hadFocus && document.activeElement !== view.dom) view.focus();
			container.scrollTop = container.scrollHeight;
		};
		const domTarget = mountedEditor.view.dom as ComposerCaretEndTarget;
		domTarget.composerCaretAtEnd = () => {
			if (mountedEditor.isDestroyed) return false;
			const { selection, doc } = mountedEditor.view.state;
			return selection.empty && selection.from >= Selection.atEnd(doc).from;
		};
		onReady(mountedEditor.view.dom);
		editor = mountedEditor;
		return () => {
			replaceDocumentInPlace = undefined;
			cancelCompositionNotify();
			delete domTarget.composerCaretAtEnd;
			mountedEditor.destroy();
		};
	});

	$effect(() => {
		const nextDocument = documentContent;
		const nextSources = sources;
		const nextSelection = initialSelection;
		const nextSelectionMarks = selectionMarks;
		if (!editor || nextDocument === appliedDocument) return;
		appliedDocument = nextDocument;
		replaceDocumentInPlace?.({
			document: nextDocument,
			sources: nextSources,
			selection: nextSelection,
			selectionMarks: nextSelectionMarks,
		});
	});

	$effect(() => {
		if (!editor || viewOptions === appliedViewOptions) return;
		appliedViewOptions = viewOptions;
		editor.setEditable(viewOptions.editable, false);
	});
</script>

<div
	bind:this={container}
	data-composer-markdown-editor
	class="composer-markdown-editor max-h-[var(--composer-input-max-height,min(40dvh,150px))] overflow-auto px-4 py-3 text-base leading-6 text-composer-foreground sm:max-h-[var(--composer-input-max-height,min(40dvh,300px))] sm:px-5 sm:py-3.5"
></div>

<style>
	.composer-markdown-editor :global(.tiptap) {
		outline: none;
		overflow-wrap: break-word;
		white-space: pre-wrap;
	}
	.composer-markdown-editor :global(p) {
		margin: 0;
	}
	.composer-markdown-editor :global(p.is-editor-empty:first-child::before) {
		content: attr(data-placeholder);
		color: hsl(var(--muted-foreground));
		float: left;
		height: 0;
		pointer-events: none;
	}
	.composer-markdown-editor :global(.tiptap > * + *) {
		margin-top: 0.75rem;
	}
	.composer-markdown-editor :global(h1),
	.composer-markdown-editor :global(h2),
	.composer-markdown-editor :global(h3) {
		font-size: 1em;
		font-weight: 600;
	}
	.composer-markdown-editor :global(ul),
	.composer-markdown-editor :global(ol) {
		padding-left: 1.5rem;
	}
	.composer-markdown-editor :global(ul) {
		list-style: disc;
	}
	.composer-markdown-editor :global(ol) {
		list-style: decimal;
	}
	.composer-markdown-editor :global(blockquote) {
		border-left: 2px solid hsl(var(--border));
		padding-left: 0.75rem;
	}
	.composer-markdown-editor :global(a) {
		color: hsl(var(--primary));
		text-decoration: underline;
	}
	.composer-markdown-editor :global(code) {
		font-family: var(--interface-mono-font-override, monospace);
		background: hsl(var(--muted));
		border-radius: 0.25rem;
		padding: 0.1rem 0.25rem;
	}
	.composer-markdown-editor :global(pre) {
		background: hsl(var(--muted));
		border-radius: 0.5rem;
		padding: 0.75rem;
		overflow: auto;
	}
	.composer-markdown-editor :global(pre code) {
		padding: 0;
	}
	.composer-markdown-editor :global(table) {
		border-collapse: collapse;
		width: 100%;
		table-layout: auto;
	}
	.composer-markdown-editor :global(th),
	.composer-markdown-editor :global(td) {
		border: 0;
		border-bottom: 1px solid hsl(var(--border));
		min-width: 2.5rem;
		padding: 0.625rem 0.75rem;
		vertical-align: top;
		text-align: left;
	}
	.composer-markdown-editor :global(:is(th, td):first-child) {
		padding-left: 0;
	}
	.composer-markdown-editor :global(:is(th, td):last-child) {
		padding-right: 0;
	}
	.composer-markdown-editor :global(tr:last-child td) {
		border-bottom: 0;
	}
	.composer-markdown-editor :global(th) {
		font-weight: 600;
	}
	.composer-markdown-editor :global(.selectedCell) {
		background: hsl(var(--accent));
	}
	.composer-markdown-editor :global(ul[data-type='taskList']) {
		list-style: none;
		padding-left: 0;
	}
	.composer-markdown-editor :global(ul[data-type='taskList'] > li) {
		display: flex;
		align-items: baseline;
		gap: 0.5rem;
	}
	.composer-markdown-editor :global(ul[data-type='taskList'] > li > div) {
		flex: 1;
		min-width: 0;
	}
</style>
