<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import type { PullRequestReviewPost, PullRequestReviewPostStatus } from '$shared/pull-request-reviews';
	import type { WorkflowRunOrigin } from '$shared/workflow-types';
	import { ApiError } from '$lib/api/client.js';
	import { abandonPullRequestWorkflowPost, getPullRequestWorkflowPost } from '$lib/api/workflow-pull-request-triggers.js';
	import { isDefiniteWorkflowRejection } from '$lib/workflows/launch/workflow-intent-receipt.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowConfirmDialog from './WorkflowConfirmDialog.svelte';

	type PullRequestOrigin = Extract<WorkflowRunOrigin, { kind: 'pullRequest' }>;
	type Claim = { runId: string; origin: PullRequestOrigin };
	let { runId, origin, journalVersion }: { runId: string; origin: PullRequestOrigin; journalVersion: number } = $props();
	let post = $state.raw<PullRequestReviewPost | null>(null);
	let error = $state(false);
	let loading = $state(false);
	let refresh = $state(0);
	let confirmation = $state.raw<Claim | null>(null);
	let abandoning = $state.raw<Claim | null>(null);
	let abandonError = $state<string | null>(null);
	let needsReadback = $state(false);
	let disposed = false;
	onDestroy(() => { disposed = true; });
	let loadedClaim = $state.raw<Claim | null>(null);
	const canAbandon = $derived(loadedClaim !== null && isCurrent(loadedClaim) && post?.status === 'unknown' && !loading && !error && !needsReadback && !abandoning);
	const labels = {
		none: m.workflow_pr_post_none,
		posted: m.workflow_pr_post_posted,
		'too-long': m.workflow_pr_post_too_long,
		stale: m.workflow_pr_post_stale,
		failed: m.workflow_pr_post_failed,
		unknown: m.workflow_pr_post_unknown,
		abandoned: m.workflow_pr_post_abandoned,
	} satisfies Record<PullRequestReviewPostStatus, () => string>;
	const statusText = $derived.by(() => {
		if (abandoning) return m.workflow_pr_post_abandon_pending();
		if (loading) return m.workflow_loading();
		if (error) return m.workflow_pr_post_status_error();
		return labels[post?.status ?? 'none']();
	});

	const commentUrl = $derived.by(() => {
		if (post?.status !== 'posted' || !post.commentUrl) return null;
		try {
			const url = new URL(post.commentUrl);
			return url.protocol === 'https:' && !url.username && !url.password ? url.href : null;
		} catch {
			return null;
		}
	});

	$effect(() => {
		const claim = { runId, origin };
		journalVersion;
		refresh;
		if (untrack(() => !loadedClaim || !isCurrent(loadedClaim))) {
			post = null;
			confirmation = null;
			abandonError = null;
			needsReadback = false;
		}
		if (untrack(() => abandoning !== null && isCurrent(abandoning))) return;
		const controller = new AbortController();
		loading = true;
		error = false;
		void getPullRequestWorkflowPost(claim.runId, controller.signal).then((response) => {
			if (controller.signal.aborted || !isCurrent(claim)) return;
			loadedClaim = claim;
			post = response.post;
			needsReadback = false;
			if (response.post?.status !== 'unknown') {
				confirmation = null;
				abandonError = null;
			}
		}).catch(() => {
			if (!controller.signal.aborted) error = true;
		}).finally(() => {
			if (!controller.signal.aborted) loading = false;
		});
		return () => controller.abort();
	});

	function isCurrent(claim: Claim): boolean {
		return !disposed && claim.runId === runId && claim.origin.claimId === origin.claimId;
	}

	async function abandon(claim: Claim): Promise<boolean> {
		if (!canAbandon || !isCurrent(claim) || confirmation !== claim) return true;
		confirmation = null;
		abandoning = claim;
		abandonError = null;
		try {
			const result = await abandonPullRequestWorkflowPost({ runId: claim.runId, confirm: true });
			if (isCurrent(claim)) post = result;
		} catch (cause) {
			if (isCurrent(claim)) {
				if (cause instanceof ApiError && cause.status === 409) {
					abandonError = m.workflow_pr_post_abandon_conflict();
					needsReadback = true;
					refresh += 1;
				} else if (isDefiniteWorkflowRejection(cause)) {
					abandonError = cause.message;
				} else {
					abandonError = m.workflow_pr_post_abandon_unknown();
					needsReadback = true;
				}
			}
		} finally {
			if (abandoning === claim) abandoning = null;
		}
		return true;
	}
</script>

<section class="flex flex-wrap items-center gap-2 border-b border-border px-3 py-1 text-xs" aria-label={m.workflow_pr_post_status()} data-workflow-pr-post-status={post?.status ?? ''}>
	<strong>{m.workflow_pr_post_status()}</strong>
	<span role="status">{statusText}</span>
	{#if post?.actor}<span>{m.workflow_pr_post_actor({ login: post.actor.login, id: post.actor.id })}</span>{/if}
	{#if post?.message}<span class="break-words text-muted-foreground">{post.message}</span>{/if}
	{#if post?.abandonedAt}<time datetime={post.abandonedAt} class="text-muted-foreground">{post.abandonedAt}</time>{/if}
	{#if commentUrl}<a href={commentUrl} target="_blank" rel="noopener noreferrer" class="underline">{m.workflow_pr_post_open()}</a>{/if}
	<button type="button" class="workflow-button" disabled={loading || abandoning !== null} title={m.workflow_pr_post_refresh()} aria-label={m.workflow_pr_post_refresh()}
		onclick={() => { refresh += 1; }}><RefreshCw class="size-3" aria-hidden="true" /></button>
	{#if post?.status === 'unknown'}
		<button type="button" class="workflow-button" disabled={!canAbandon}
			onclick={() => { if (canAbandon) confirmation = loadedClaim; }}>{m.workflow_pr_post_abandon()}</button>
	{/if}
	{#if abandonError}<p role="alert" class="basis-full text-destructive">{abandonError}</p>{/if}
</section>

{#if confirmation}
	{@const claim = confirmation}
	<WorkflowConfirmDialog title={m.workflow_pr_post_abandon()}
		description={m.workflow_pr_post_abandon_description({ number: claim.origin.prNumber, head: claim.origin.observedHead })}
		confirmLabel={m.workflow_pr_post_abandon()} destructive onconfirm={() => abandon(claim)} onclose={() => { confirmation = null; }} />
{/if}
