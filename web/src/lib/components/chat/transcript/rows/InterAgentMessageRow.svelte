<script lang="ts">
	import { appPath } from '$lib/deployment/paths';
	import { workflowRunHref } from '$lib/workflows/runs/workflow-run-link.js';
	import type { ResolveMarkdownImageFile } from '$lib/chat/file-links/file-link-resolver.js';
	import { TranscriptNoticeMessage, UserMessage } from '$shared/chat-types';
	import type {
		InterAgentMessageOutcomeNoticeDetail,
		InterAgentMessageReceivedNoticeDetail,
	} from '$shared/transcript-notice-details';
	import Check from '@lucide/svelte/icons/check';
	import MessageSquareReply from '@lucide/svelte/icons/message-square-reply';
	import Send from '@lucide/svelte/icons/send';
	import X from '@lucide/svelte/icons/x';
	import { stripLegacyInterAgentOutcomePrefix } from '$lib/chat/transcript/inter-agent-message-presentation';
	import type { ResolveChatReference } from '$lib/chat/transcript/chat-reference.js';
	import * as m from '$lib/paraglide/messages.js';
	import ChatReference from '../../ChatReference.svelte';
	import Markdown from '$lib/components/rich-text/Markdown.svelte';
	import type { MarkdownLinkNavigateEvent } from '$lib/components/rich-text/Markdown.svelte';
	import type { ConversationDisclosureStatePort } from '../conversation-feed-item-state.svelte.js';
	import ChatEventCard from './ChatEventCard.svelte';
	import CollapsibleBody from './CollapsibleBody.svelte';
	import CliPresentationHeader from './CliPresentationHeader.svelte';
	import { cliPresentationSurfaceClass } from '$lib/chat/transcript/cli-presentation-style';
	import { userMessageBodyDisclosure } from '$lib/chat/transcript/user-message-body-disclosure.js';
	import { userMessageBody } from '$shared/user-message-presentation';
	import { cn } from '$lib/utils/cn';

	interface Props {
		message: TranscriptNoticeMessage | UserMessage;
		detail: InterAgentMessageOutcomeNoticeDetail | InterAgentMessageReceivedNoticeDetail;
		resolveChatReference?: ResolveChatReference;
		resolveImageFile?: ResolveMarkdownImageFile;
		fileLinkBasePath?: string | null;
		onLinkNavigate?: (link: MarkdownLinkNavigateEvent) => boolean | void;
		acquireTransientActivity?: (close: () => void) => () => void;
		disclosureState?: ConversationDisclosureStatePort;
		alwaysExpanded?: boolean;
	}

	let {
		message,
		detail,
		resolveChatReference,
		resolveImageFile,
		fileLinkBasePath,
		onLinkNavigate,
		acquireTransientActivity,
		disclosureState,
		alwaysExpanded = false,
	}: Props = $props();

	const isOutcome = $derived(detail.type === 'inter-agent-message-outcome');
	const direction = $derived(isOutcome ? 'sent' : 'received');
	const displayTitle = $derived(
		isOutcome
			? m.chat_message_inter_agent_sent_title()
			: detail.type === 'inter-agent-message-received' &&
				  detail.fromRunId &&
				  message.type === 'transcript-notice' &&
				  message.title
				? message.title
				: m.chat_message_inter_agent_received_title(),
	);
	const senderName = $derived(
		detail.type === 'inter-agent-message-received' && !detail.fromChatId && !detail.fromRunId &&
		message.type === 'transcript-notice' && message.title?.startsWith('Message from ')
			? message.title.slice('Message from '.length)
			: null,
	);
	const participantLabel = $derived(
		isOutcome ? m.chat_message_inter_agent_to() : m.chat_message_inter_agent_from(),
	);
	const isUserReply = $derived(
		message instanceof UserMessage && message.presentation?.replyFrom !== undefined,
	);
	const messageBody = $derived(
		detail.type === 'inter-agent-message-outcome'
			? stripLegacyInterAgentOutcomePrefix(message.content, detail.results)
			: message instanceof UserMessage
				? userMessageBody(message)
				: message.content,
	);
	const presentation = $derived(
		isUserReply && message instanceof UserMessage ? message.presentation : undefined,
	);
	const surfaceClass = $derived(
		presentation?.style ? cliPresentationSurfaceClass(presentation.style) : '',
	);
	const customStyle = $derived(presentation?.style === 'custom' ? presentation.customStyle : null);
	const bodyDisclosure = $derived(
		presentation?.style ? userMessageBodyDisclosure(presentation) : 'collapsed',
	);
	const disclosureKind = $derived<'cli-body' | 'notice-body'>(
		presentation ? 'cli-body' : 'notice-body',
	);
	const resolveFiles = $derived(isOutcome || isUserReply);

	const participants = $derived.by(() => {
		if (detail.type === 'inter-agent-message-received') {
			if (detail.fromChatId !== null) {
				return [{ chatId: detail.fromChatId, status: null }];
			}
			return [{ chatId: null, status: null }];
		}

		return detail.results.map((result) => ({
			chatId: result.chatId,
			status: result.status === 'failed' ? ('failed' as const) : ('sent' as const),
		}));
	});
</script>

<div
	class="inter-agent-message-row flex min-w-0 justify-start"
	class:w-full={isUserReply}
	data-inter-agent-message-direction={direction}
	style:--cli-presentation-accent-light={customStyle?.lightAccent}
	style:--cli-presentation-accent-dark={customStyle?.darkAccent}
>
	<div class="w-full min-w-0 sm:w-auto sm:max-w-[85%]">
		<ChatEventCard variant="neutral" compact class={cn('inter-agent-message-card', surfaceClass)}>
			{#snippet body()}
			{#if presentation?.title}
				<CliPresentationHeader style={presentation.style} title={presentation.title} />
			{:else}
				<div class="flex min-w-0 items-center gap-2">
					{#if isOutcome}
						<Send class="size-3.5 shrink-0" aria-hidden="true" />
					{:else}
						<MessageSquareReply class="size-3.5 shrink-0" aria-hidden="true" />
					{/if}
					<span class="min-w-0 flex-1 truncate text-xs font-medium" title={displayTitle}>
						{displayTitle}
					</span>
				</div>
			{/if}
				<div
					class="inter-agent-message-participants mt-2 grid grid-cols-[auto_minmax(0,1fr)] items-baseline gap-x-2"
				>
					<div class="text-xs font-medium leading-5 text-muted-foreground">{participantLabel}</div>
					<ul class="min-w-0 space-y-1.5">
						{#each participants as participant, index (index)}
							<li class="flex min-w-0 items-center gap-1.5 leading-5">
								{#if detail.type === 'inter-agent-message-received' && detail.fromRunId}
									<a class="text-primary hover:underline" href={appPath(workflowRunHref(detail.fromRunId))}>{m.workflow_open_run()}</a>
								{:else if participant.chatId}
									<ChatReference
										chatId={participant.chatId}
										resolution={resolveChatReference?.(participant.chatId) ?? null}
										class="inline-flex min-w-0 items-center gap-1.5"
										linkClass="text-primary hover:underline"
										titleClass="min-w-0 truncate text-sm"
										idClass="shrink-0 text-[11px] text-muted-foreground/80"
										inertTooltipPolicy="always"
									/>
								{:else}
									<span
										class="min-w-0 truncate text-sm"
										title={senderName || m.chat_message_inter_agent_sender_hidden()}
									>
										{senderName || m.chat_message_inter_agent_sender_hidden()}
									</span>
								{/if}
								{#if participant.status === 'failed'}
									<span
										class="inline-flex shrink-0 text-status-error-foreground"
										role="img"
										aria-label={m.chat_message_inter_agent_send_failed()}
										title={m.chat_message_inter_agent_send_failed()}
									>
										<X class="size-3.5" aria-hidden="true" />
									</span>
								{:else if participant.status === 'sent'}
									<span
										class="inline-flex shrink-0 text-status-success-foreground"
										role="img"
										aria-label={m.chat_message_inter_agent_send_succeeded()}
										title={m.chat_message_inter_agent_send_succeeded()}
									>
										<Check class="size-3.5" aria-hidden="true" />
									</span>
								{/if}
							</li>
						{/each}
					</ul>
				</div>
				<div class="inter-agent-message-divider -mx-3 mt-2 border-t border-border"></div>
				<CollapsibleBody
					disclosure={bodyDisclosure}
					{alwaysExpanded}
					expanded={disclosureState?.open(disclosureKind, 'body', false)}
					onExpandedChange={disclosureState
						? (expanded) => disclosureState.setOpen(disclosureKind, 'body', expanded, false)
						: undefined}
				>
					<div class="pt-2 text-sm">
						<Markdown
							source={messageBody}
							variant="presented"
							fileLinkBasePath={resolveFiles ? (fileLinkBasePath ?? undefined) : undefined}
							onLinkNavigate={resolveFiles ? onLinkNavigate : undefined}
							resolveImageFile={resolveFiles ? resolveImageFile : undefined}
							{resolveChatReference}
							chatReferencePolicy="explicit"
							{acquireTransientActivity}
						/>
					</div>
				</CollapsibleBody>
			{/snippet}
		</ChatEventCard>
	</div>
</div>
