<script lang="ts">
	import { untrack } from 'svelte';
	import type { JSONContent } from '@tiptap/core';
	import ComposerMarkdownEditor from '$lib/components/chat/composer/ComposerMarkdownEditor.svelte';
	import { parseComposerMarkdown } from '$lib/components/chat/composer/composer-markdown-parser.js';
	import PromptEditor from '$lib/components/prompt-editor/PromptEditor.svelte';
	import CodeEditor from '$lib/components/files/CodeEditor.svelte';
	import type { FileViewSession } from '$lib/files/sessions/file-view-session.svelte.js';
	import {
		setSurfaceFrameBridge,
		type SurfaceFrameBridge,
	} from '$lib/workspace/surface-frame-context.js';
	import type { GlobalShortcutOverrides } from '$lib/workspace/global-shortcuts.js';
	import type { ClipboardShortcutPorts } from '$lib/workspace/clipboard-shortcuts.js';
	import KeyboardShortcutsHost from './KeyboardShortcutsHost.svelte';

	interface KeyboardShortcutsEditorsHostProps {
		editor: 'formatted composer' | 'prompt editor' | 'file editor';
		composer?: { document: JSONContent; sources: (string | null)[] };
		prompt?: { text: string; onTextChange: (text: string) => void };
		file?: { session: FileViewSession; bridge: SurfaceFrameBridge };
		globalShortcuts?: GlobalShortcutOverrides;
		clipboard?: ClipboardShortcutPorts;
	}

	let {
		editor,
		composer,
		prompt,
		file,
		globalShortcuts,
		clipboard,
	}: KeyboardShortcutsEditorsHostProps = $props();
	const bridge = untrack(() => file?.bridge);
	if (bridge) setSurfaceFrameBridge(() => bridge);

	const appShell = {
		openSidebarSearch: () => undefined,
		requestNewChat: () => undefined,
		requestRenameSelectedChat: () => undefined,
		requestRenameRun: () => undefined,
		requestDeleteSelectedChat: () => undefined,
		openSettings: () => undefined,
	};
	const navigation = {
		requestNavigateChatAbove: () => undefined,
		requestNavigateChatBelow: () => undefined,
	};
</script>

<KeyboardShortcutsHost {appShell} {navigation} focusOwner="chat" {globalShortcuts} {clipboard}>
	{#if editor === 'formatted composer'}
		<ComposerMarkdownEditor
			document={composer!.document}
			sources={composer!.sources}
			readOnly={false}
			snippetTrigger=";;"
			onChange={() => undefined}
			onMention={() => undefined}
			onSnippet={() => true}
			onSourceAction={() => undefined}
			onComposerKeydown={() => undefined}
			onCompletionKeydown={() => false}
			onReady={() => undefined}
			onLargePaste={() => undefined}
			onMarkdownPaste={(source, caret, apply) => apply(parseComposerMarkdown({ source, caret })!)}
			onOverflow={() => undefined}
		/>
	{:else if editor === 'prompt editor'}
		<PromptEditor
			text={prompt!.text}
			selection={{ anchor: 0, head: 0 }}
			focusRequestId={0}
			readOnly={false}
			ariaLabel="Prompt"
			onTextChange={prompt!.onTextChange}
			onSelectionChange={() => undefined}
		/>
	{:else}
		<CodeEditor session={file!.session} />
	{/if}
</KeyboardShortcutsHost>
