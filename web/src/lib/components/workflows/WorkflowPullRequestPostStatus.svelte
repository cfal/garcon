<script lang="ts">
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import type { PullRequestReviewPost, PullRequestReviewPostStatus } from '$shared/pull-request-reviews';
	import { getPullRequestWorkflowPost } from '$lib/api/workflow-pull-request-triggers.js';
	import * as m from '$lib/paraglide/messages.js';

	let { runId, journalVersion }: { runId: string; journalVersion: number } = $props();
	let post = $state.raw<PullRequestReviewPost | null>(null);
	let error = $state(false);
	let loading = $state(false);
	let refresh = $state(0);
	const labels = {
		none: m.workflow_pr_post_none,
		posted: m.workflow_pr_post_posted,
		'too-long': m.workflow_pr_post_too_long,
		stale: m.workflow_pr_post_stale,
		failed: m.workflow_pr_post_failed,
		unknown: m.workflow_pr_post_unknown,
		abandoned: m.workflow_pr_post_abandoned,
	} satisfies Record<PullRequestReviewPostStatus, () => string>;
	let loadedRun: string | null = null;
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
		const id = runId;
		journalVersion;
		refresh;
		if (id !== loadedRun) post = null;
		loadedRun = id;
		const controller = new AbortController();
		loading = true;
		error = false;
		void getPullRequestWorkflowPost(id, controller.signal).then((response) => {
			if (!controller.signal.aborted) post = response.post;
		}).catch(() => {
			if (!controller.signal.aborted) error = true;
		}).finally(() => {
			if (!controller.signal.aborted) loading = false;
		});
		return () => controller.abort();
	});
</script>

<section class="flex flex-wrap items-center gap-2 border-b border-border px-3 py-1 text-xs" aria-label={m.workflow_pr_post_status()} data-workflow-pr-post-status={post?.status ?? ''}>
	<strong>{m.workflow_pr_post_status()}</strong>
	<span role="status">{loading ? m.workflow_loading() : error ? m.workflow_pr_post_status_error() : post ? labels[post.status]() : m.workflow_pr_post_none()}</span>
	{#if post?.actor}<span>{m.workflow_pr_post_actor({ login: post.actor.login, id: post.actor.id })}</span>{/if}
	{#if post?.message}<span class="break-words text-muted-foreground">{post.message}</span>{/if}
	{#if commentUrl}<a href={commentUrl} target="_blank" rel="noopener noreferrer" class="underline">{m.workflow_pr_post_open()}</a>{/if}
	<button type="button" class="workflow-button" disabled={loading} title={m.workflow_pr_post_refresh()} aria-label={m.workflow_pr_post_refresh()}
		onclick={() => { refresh += 1; }}><RefreshCw class="size-3" aria-hidden="true" /></button>
</section>
