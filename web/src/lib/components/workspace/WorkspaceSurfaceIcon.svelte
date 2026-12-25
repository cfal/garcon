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

	let { kind, size }: { kind: ActiveSurfaceKind; size?: number } = $props();
	const iconClass = $derived(size === undefined ? 'h-3.5 w-3.5 shrink-0' : 'shrink-0');
</script>

{#if kind === 'chat'}<MessageSquare class={iconClass} {size} />
{:else if kind === 'git'}<GitBranch class={iconClass} {size} />
{:else if kind === 'git-history'}<History class={iconClass} {size} />
{:else if kind === 'git-compare'}<GitCompareArrows class={iconClass} {size} />
{:else if kind === 'pull-requests'}<GitPullRequest class={iconClass} {size} />
{:else if kind === 'files'}<Files class={iconClass} {size} />
{:else if kind === 'commit'}<GitCommitHorizontal class={iconClass} {size} />
{:else if kind === 'chat-map'}<Waypoints class={iconClass} {size} />
{:else if kind === 'chat-canvas'}<PanelsTopLeft class={iconClass} {size} />
{:else if kind === 'chat-board'}<Columns3 class={iconClass} {size} />
{:else if kind === 'tickets'}<Tickets class={iconClass} {size} />
{:else if kind === 'usage'}<ChartSpline class={iconClass} {size} />
{:else if kind === 'workflow-editor'}<Workflow class={iconClass} {size} />
{:else if kind === 'workflow-run'}<Activity class={iconClass} {size} />
{:else if kind === 'browser'}<Globe class={iconClass} {size} />
{:else if kind === 'terminal' || kind === 'terminal-launcher'}<SquareTerminal
		class={iconClass}
		{size}
	/>
{:else}<FileCode class={iconClass} {size} />{/if}
