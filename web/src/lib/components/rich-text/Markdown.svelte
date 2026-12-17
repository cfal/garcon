<script module lang="ts">
	import {
		buildUnsupportedHTML,
		defaultRenderers,
		defaultSanitizeUrl,
		type ParagraphSnippetProps,
		type RendererComponent,
		type Renderers,
		type SanitizeUrlFn,
	} from '@humanspeak/svelte-markdown';
	import { markedKatex } from '@humanspeak/svelte-markdown/extensions/katex';
	import {
		parseFileLink,
		splitFileHref,
		type ParsedFileLink,
	} from '$lib/chat/file-links/file-link-parser.js';
	import { createChatReferenceMarkdownExtension } from '$lib/chat/transcript/chat-reference-markdown.js';
	import MathRenderer from '$lib/components/rich-text/MathRenderer.svelte';
	import { createLiteralHtmlMarkdownExtension } from '$lib/components/rich-text/markdown-html-policy';
	import { createImageParagraphMarkdownExtension } from './markdown-image-paragraph';

	interface MathRenderers extends Renderers {
		inlineKatex: RendererComponent;
		blockKatex: RendererComponent;
	}

	const baseMarkdownExtensions = [
		markedKatex({ singleDollarInline: true }),
		createLiteralHtmlMarkdownExtension(),
		createImageParagraphMarkdownExtension(),
	];
	const preserveLineBreaks = { breaks: true };
	const bareChatIdMarkdownExtensions = [
		...baseMarkdownExtensions,
		createChatReferenceMarkdownExtension(),
	];
	const safeRenderers: Partial<MathRenderers> = {
		...defaultRenderers,
		html: buildUnsupportedHTML(),
		inlineKatex: MathRenderer,
		blockKatex: MathRenderer,
	};

	const hostlessFileUrlPrefix = /^(?:file:\/\/|sandbox:)\/(?!\/)/i;
	const invalidFileUrlCharacter = /[\\\t\r\n]/;
	const encodedPathSeparator = /%(?:2f|5c)/i;

	function pathFromFileUrl(href: string | undefined): string | undefined {
		if (!href || !hostlessFileUrlPrefix.test(href)) return;
		return href.replace(hostlessFileUrlPrefix, '/');
	}

	const sanitizeMarkdownUrl: SanitizeUrlFn = (url, context) => {
		if (context.type === 'image' && /^[A-Za-z]:[/\\]/.test(url)) return url;
		if (context.type === 'html' || !hostlessFileUrlPrefix.test(url)) {
			return defaultSanitizeUrl(url, context);
		}
		if (invalidFileUrlCharacter.test(url) || encodedPathSeparator.test(splitFileHref(url).path)) {
			return '';
		}
		return url;
	};
</script>

<script lang="ts">
	import * as m from '$lib/paraglide/messages.js';
	import SvelteMarkdown from '@humanspeak/svelte-markdown';
	import { scheduleMarkdownTokenCacheTrim } from './markdown-token-cache';
	import MarkdownImage from './MarkdownImage.svelte';
	import MarkdownLinkActions from './MarkdownLinkActions.svelte';
	import type { ResolveMarkdownImageFile } from '$lib/chat/file-links/file-link-resolver.js';
	import CodeBlock from '$lib/components/rich-text/CodeBlock.svelte';
	import ChatReference from '$lib/components/chat/ChatReference.svelte';
	import MermaidBlock from '$lib/components/rich-text/MermaidBlock.svelte';
	import {
		parseChatReferenceHref,
		type ResolveChatReference,
	} from '$lib/chat/transcript/chat-reference.js';

	type MarkdownVariant = 'assistant' | 'user' | 'presented' | 'thinking';
	type ChatReferencePolicy = 'disabled' | 'explicit' | 'explicit-and-bare';

	export interface MarkdownLinkNavigateEvent {
		rawHref: string;
		kind: 'file' | 'ignored';
	}

	interface Props {
		source?: string;
		variant?: MarkdownVariant;
		class?: string;
		fileLinkBasePath?: string;
		resolveImageFile?: ResolveMarkdownImageFile;
		onLinkNavigate?: (link: MarkdownLinkNavigateEvent) => boolean | void;
		resolveChatReference?: ResolveChatReference;
		chatReferencePolicy?: ChatReferencePolicy;
		acquireTransientActivity?: (close: () => void) => () => void;
	}

	const VARIANT_STYLES: Record<
		MarkdownVariant,
		{
			container: string;
			link: string;
			chatReferenceId: string;
			code: string;
			blockquote: string;
		}
	> = {
		assistant: {
			container:
				'markdown-body prose prose-sm max-w-none min-w-0 max-w-full break-words prose-pre:bg-transparent prose-pre:text-inherit prose-pre:p-3 prose-pre:m-0 prose-pre:rounded-none text-foreground prose-headings:text-foreground prose-p:text-foreground prose-li:text-foreground prose-strong:text-foreground',
			link: 'text-primary hover:underline',
			chatReferenceId: 'text-muted-foreground/80',
			code: 'rounded-md border border-border bg-muted px-1.5 py-0.5 font-mono text-[0.9em] text-foreground',
			blockquote: 'my-2 border-l-4 border-border pl-4 italic text-muted-foreground',
		},
		user: {
			container:
				'markdown-body prose prose-sm max-w-none min-w-0 max-w-full break-words prose-pre:bg-transparent prose-pre:text-inherit prose-pre:p-3 prose-pre:m-0 prose-pre:rounded-none text-inherit prose-headings:text-inherit prose-p:text-inherit prose-li:text-inherit prose-strong:text-inherit',
			link: 'text-inherit underline opacity-90 hover:opacity-100',
			chatReferenceId: 'text-current opacity-70',
			code: 'rounded-md border border-current/30 bg-current/10 px-1.5 py-0.5 font-mono text-[0.9em] text-inherit',
			blockquote: 'my-2 border-l-4 border-current/40 pl-4 italic text-inherit opacity-90',
		},
		presented: {
			container:
				'markdown-body prose prose-sm max-w-none min-w-0 max-w-full break-words prose-pre:bg-transparent prose-pre:text-inherit prose-pre:p-3 prose-pre:m-0 prose-pre:rounded-none text-inherit prose-headings:text-inherit prose-p:text-inherit prose-li:text-inherit prose-strong:text-inherit',
			link: 'text-inherit underline opacity-90 hover:opacity-100',
			chatReferenceId: 'text-current opacity-70',
			code: 'rounded-md border border-current/30 bg-current/10 px-1.5 py-0.5 font-mono text-[0.9em] text-inherit',
			blockquote: 'my-2 border-l-4 border-current/40 pl-4 italic text-inherit opacity-90',
		},
		thinking: {
			container:
				'markdown-body prose prose-sm max-w-none min-w-0 max-w-full break-words prose-pre:bg-transparent prose-pre:text-inherit prose-pre:p-3 prose-pre:m-0 prose-pre:rounded-none text-foreground prose-headings:text-foreground prose-p:text-foreground prose-li:text-foreground prose-strong:text-foreground',
			link: 'text-primary hover:underline',
			chatReferenceId: 'text-muted-foreground/80',
			code: 'rounded-md border border-border bg-muted px-1.5 py-0.5 font-mono text-[0.9em] text-foreground',
			blockquote: 'my-2 border-l-4 border-border pl-4 italic text-muted-foreground',
		},
	};

	let {
		source = '',
		variant = 'assistant',
		class: className = '',
		fileLinkBasePath,
		resolveImageFile,
		onLinkNavigate,
		resolveChatReference,
		chatReferencePolicy = 'disabled',
		acquireTransientActivity,
	}: Props = $props();

	const parserOptions = $derived(
		fileLinkBasePath ? { projectBasePath: fileLinkBasePath } : undefined,
	);
	let blockedLink = $state<{
		href: string;
		source: string;
		basePath?: string;
		reason: ParsedFileLink['blockedReason'];
	} | null>(null);
	const blockedLinkMessage = $derived.by(() => {
		if (
			!blockedLink ||
			blockedLink.source !== source ||
			blockedLink.basePath !== fileLinkBasePath
		) {
			return null;
		}
		if (blockedLink.reason === 'invalid-path') {
			return m.markdown_file_link_invalid_path({ path: blockedLink.href });
		}
		if (fileLinkBasePath) {
			return m.markdown_file_link_outside_root({ path: blockedLink.href, root: fileLinkBasePath });
		}
		return m.markdown_file_link_root_unavailable({ path: blockedLink.href });
	});

	const styles = $derived(VARIANT_STYLES[variant]);
	const containerClass = $derived(`${styles.container} ${className}`.trim());
	const markdownExtensions = $derived(
		chatReferencePolicy === 'explicit-and-bare'
			? bareChatIdMarkdownExtensions
			: baseMarkdownExtensions,
	);
	const markdownOptions = $derived(
		variant === 'user' || variant === 'presented' ? preserveLineBreaks : undefined,
	);

	$effect(() => {
		source;
		markdownOptions;
		markdownExtensions;
		scheduleMarkdownTokenCacheTrim();
	});

	function openFile(rawHref: string): void {
		onLinkNavigate?.({ rawHref, kind: 'file' });
	}

	function activateFileLink({ rawHref, kind, blockedReason }: ParsedFileLink): void {
		blockedLink = null;
		if (kind === 'file') {
			openFile(rawHref);
		} else if (blockedReason) {
			blockedLink = { href: rawHref, source, basePath: fileLinkBasePath, reason: blockedReason };
		}
	}

	function stopParentContextTriggerGesture(event: PointerEvent | MouseEvent): void {
		event.stopPropagation();
	}
</script>

<div class={containerClass}>
	<SvelteMarkdown
		{source}
		options={markdownOptions}
		extensions={markdownExtensions}
		renderers={safeRenderers}
		sanitizeUrl={sanitizeMarkdownUrl}
	>
		{#snippet code({ lang, text })}
			{#if lang?.trim().toLowerCase().split(/\s+/, 1)[0] === 'mermaid'}
				<svelte:boundary>
					<MermaidBlock {text} {acquireTransientActivity} />
					{#snippet failed()}
						<CodeBlock lang="mermaid" {text} />
					{/snippet}
				</svelte:boundary>
			{:else}
				<CodeBlock {lang} {text} />
			{/if}
		{/snippet}

		{#snippet codespan({ text })}
			<code class={styles.code}>{text}</code>
		{/snippet}

		{#snippet image({ href, title, text })}
			<MarkdownImage
				href={pathFromFileUrl(href) ?? href}
				{title}
				{text}
				{resolveImageFile}
				onOpen={onLinkNavigate ? openFile : undefined}
			/>
		{/snippet}

		{#snippet chatReference({ chatId }: { chatId: string })}
			<ChatReference
				{chatId}
				resolution={resolveChatReference?.(chatId) ?? null}
				linkClass={styles.link}
				idClass={styles.chatReferenceId}
			/>
		{/snippet}

		{#snippet link({ href, title, text, children })}
			<MarkdownLinkActions>
				{@const chatId = chatReferencePolicy === 'disabled' ? null : parseChatReferenceHref(href)}
				{@const filePath = pathFromFileUrl(href)}
				{#if filePath && onLinkNavigate}
					<button
						type="button"
						{title}
						class={`markdown-file-link ${styles.link} cursor-pointer text-start font-medium underline`}
						onpointerdowncapture={stopParentContextTriggerGesture}
						oncontextmenu={stopParentContextTriggerGesture}
						onclick={() => activateFileLink(parseFileLink(filePath, parserOptions))}
					>
						{@render children?.()}
					</button>
				{:else if filePath}
					<span {title}>{@render children?.()}</span>
				{:else if chatId}
					<ChatReference
						{chatId}
						resolution={resolveChatReference?.(chatId) ?? null}
						authoredLabelText={text}
						authoredTitle={title}
						linkClass={styles.link}
						idClass={styles.chatReferenceId}
					>
						{#snippet authoredLabel()}
							{@render children?.()}
						{/snippet}
					</ChatReference>
				{:else}
					{@const parsed = parseFileLink(href, parserOptions)}
					{@const isExternal = parsed.kind === 'ignored' && !parsed.blockedReason}
					<a
						{href}
						{title}
						class={styles.link}
						target={isExternal ? '_blank' : undefined}
						rel={isExternal ? 'noopener noreferrer' : undefined}
						onpointerdowncapture={stopParentContextTriggerGesture}
						oncontextmenu={stopParentContextTriggerGesture}
						onclick={isExternal
							? undefined
							: (event: MouseEvent) => {
									event.preventDefault();
									activateFileLink(parsed);
								}}
					>
						{@render children?.()}
					</a>
				{/if}
			</MarkdownLinkActions>
		{/snippet}

		{#snippet blockquote({ children })}
			<blockquote class={styles.blockquote}>
				{@render children?.()}
			</blockquote>
		{/snippet}

		{#snippet paragraph({ children, imageOnly }: ParagraphSnippetProps & { imageOnly?: boolean })}
			<div
				class={imageOnly ? 'markdown-image-paragraph break-words' : 'mb-1 last:mb-0 break-words'}
			>
				{@render children?.()}
			</div>
		{/snippet}
	</SvelteMarkdown>
	{#if blockedLinkMessage}
		<div
			role="alert"
			class="markdown-link-alert not-prose mt-2 rounded-md border border-border bg-muted p-3 text-sm text-foreground break-words"
		>
			{blockedLinkMessage}
		</div>
	{/if}
</div>

<style>
	.markdown-image-paragraph {
		margin-block: 0.5rem;
	}
</style>
