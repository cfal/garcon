<script lang="ts">
	import FileCode from '@lucide/svelte/icons/file-code';
	import Globe from '@lucide/svelte/icons/globe';
	import Files from '@lucide/svelte/icons/files';
	import GitBranch from '@lucide/svelte/icons/git-branch';
	import GitCommitHorizontal from '@lucide/svelte/icons/git-commit-horizontal';
	import GitCompareArrows from '@lucide/svelte/icons/git-compare-arrows';
	import GitPullRequest from '@lucide/svelte/icons/git-pull-request';
	import History from '@lucide/svelte/icons/history';
	import MessageSquare from '@lucide/svelte/icons/message-square';
	import PanelsTopLeft from '@lucide/svelte/icons/panels-top-left';
	import SquareTerminal from '@lucide/svelte/icons/square-terminal';
	import Waypoints from '@lucide/svelte/icons/waypoints';
	import Columns3 from '@lucide/svelte/icons/columns-3';
	import Tickets from '@lucide/svelte/icons/tickets';
	import ChartSpline from '@lucide/svelte/icons/chart-spline';
	import Workflow from '@lucide/svelte/icons/workflow';
	import Activity from '@lucide/svelte/icons/activity';
	import type { ActiveSurfaceKind } from '$lib/workspace/surface-types.js';

	let {
		kind,
		size,
		class: className = size === undefined ? 'h-3.5 w-3.5 shrink-0' : 'shrink-0',
	}: { kind: ActiveSurfaceKind; size?: number; class?: string } = $props();
</script>

{#if kind === 'chat'}<MessageSquare class={className} {size} />
{:else if kind === 'git'}<GitBranch class={className} {size} />
{:else if kind === 'git-history'}<History class={className} {size} />
{:else if kind === 'git-compare'}<GitCompareArrows class={className} {size} />
{:else if kind === 'pull-requests'}<GitPullRequest class={className} {size} />
{:else if kind === 'files'}<Files class={className} {size} />
{:else if kind === 'commit'}<GitCommitHorizontal class={className} {size} />
{:else if kind === 'chat-map'}<Waypoints class={className} {size} />
{:else if kind === 'chat-canvas'}<PanelsTopLeft class={className} {size} />
{:else if kind === 'chat-board'}<Columns3 class={className} {size} />
{:else if kind === 'tickets'}<Tickets class={className} {size} />
{:else if kind === 'usage'}<ChartSpline class={className} {size} />
{:else if kind === 'workflows'}<Workflow class={className} {size} />
{:else if kind === 'workflow-editor'}<Workflow class={className} {size} />
{:else if kind === 'workflow-run'}<Activity class={className} {size} />
{:else if kind === 'browser'}<Globe class={className} {size} />
{:else if kind === 'terminal' || kind === 'terminal-launcher'}<SquareTerminal
		class={className}
		{size}
	/>
{:else}<FileCode class={className} {size} />{/if}
