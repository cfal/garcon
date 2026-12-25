import type { Component } from 'svelte';
import Activity from '@lucide/svelte/icons/activity';
import ChartSpline from '@lucide/svelte/icons/chart-spline';
import Columns3 from '@lucide/svelte/icons/columns-3';
import FileCode from '@lucide/svelte/icons/file-code';
import Files from '@lucide/svelte/icons/files';
import GitBranch from '@lucide/svelte/icons/git-branch';
import GitCommitHorizontal from '@lucide/svelte/icons/git-commit-horizontal';
import GitCompareArrows from '@lucide/svelte/icons/git-compare-arrows';
import GitPullRequest from '@lucide/svelte/icons/git-pull-request';
import Globe from '@lucide/svelte/icons/globe';
import History from '@lucide/svelte/icons/history';
import MessageSquare from '@lucide/svelte/icons/message-square';
import PanelsTopLeft from '@lucide/svelte/icons/panels-top-left';
import SquareTerminal from '@lucide/svelte/icons/square-terminal';
import Tickets from '@lucide/svelte/icons/tickets';
import Waypoints from '@lucide/svelte/icons/waypoints';
import Workflow from '@lucide/svelte/icons/workflow';
import * as m from '$lib/paraglide/messages.js';
import { lazyRenderer } from '$lib/utils/lazy-renderer.js';
import type { ActiveSurfaceKind, PortableSingletonKind } from '$lib/workspace/surface-types.js';

type SurfaceLabel = () => string;
type SurfaceIcon = Component<{ class?: string | null; size?: number | string }>;
type SurfaceRenderer = () => Promise<unknown>;

export const WORKSPACE_SURFACE_LABELS = {
	chat: m.workspace_surface_chat,
	terminal: m.workspace_surface_terminal,
	'terminal-launcher': m.workspace_surface_terminal,
	git: m.workspace_surface_git,
	files: m.workspace_surface_files,
	file: m.workspace_surface_file,
	browser: m.workspace_surface_browser,
	'git-history': m.workspace_surface_git_history,
	'git-compare': m.workspace_surface_git_compare,
	tickets: m.tickets_title,
	commit: m.workspace_surface_commit,
	'pull-requests': m.workspace_surface_pull_requests_short,
	'chat-map': m.workspace_surface_chat_map,
	'chat-canvas': m.workspace_surface_chat_canvas,
	'chat-board': m.workspace_surface_chat_board,
	usage: m.workspace_surface_usage,
	'workflow-editor': m.workflow_untitled,
	'workflow-run': m.workflow_run_surface,
} satisfies Record<ActiveSurfaceKind, SurfaceLabel>;

export const WORKSPACE_SURFACE_ICONS = {
	chat: MessageSquare,
	terminal: SquareTerminal,
	'terminal-launcher': SquareTerminal,
	git: GitBranch,
	files: Files,
	file: FileCode,
	browser: Globe,
	'git-history': History,
	'git-compare': GitCompareArrows,
	tickets: Tickets,
	commit: GitCommitHorizontal,
	'pull-requests': GitPullRequest,
	'chat-map': Waypoints,
	'chat-canvas': PanelsTopLeft,
	'chat-board': Columns3,
	usage: ChartSpline,
	'workflow-editor': Workflow,
	'workflow-run': Activity,
} satisfies Record<ActiveSurfaceKind, SurfaceIcon>;

export const WORKSPACE_SURFACE_RENDERERS = {
	terminal: lazyRenderer(() => import('$lib/components/terminal/TerminalSurface.svelte')),
	'terminal-launcher': lazyRenderer(
		() => import('$lib/components/terminal/TerminalLauncherSurface.svelte'),
	),
	file: lazyRenderer(() => import('$lib/components/files/FileSurface.svelte')),
	browser: lazyRenderer(() => import('$lib/components/browser/BrowserSurface.svelte')),
	git: lazyRenderer(() => import('$lib/components/git/GitWorkbenchPanel.svelte')),
	files: lazyRenderer(() => import('$lib/components/files/FilesPanel.svelte')),
	'git-history': lazyRenderer(() => import('$lib/components/git/GitHistoryPanel.svelte')),
	'git-compare': lazyRenderer(() => import('$lib/components/git/GitComparePanel.svelte')),
	tickets: lazyRenderer(() => import('$lib/components/tickets/TicketsPanel.svelte')),
	commit: lazyRenderer(() => import('$lib/components/git/CommitSurface.svelte')),
	'pull-requests': lazyRenderer(() => import('$lib/components/pr/PullRequestsPanel.svelte')),
	'chat-map': lazyRenderer(() => import('$lib/components/chat-map/ChatMapPanel.svelte')),
	'chat-canvas': lazyRenderer(() => import('$lib/components/chat-canvas/ChatCanvasSurface.svelte')),
	'chat-board': lazyRenderer(() => import('$lib/components/chat-board/ChatBoardPanel.svelte')),
	usage: lazyRenderer(() => import('$lib/components/usage/UsagePanel.svelte')),
	'workflow-editor': lazyRenderer(
		() => import('$lib/components/workflows/WorkflowEditorSurface.svelte'),
	),
	'workflow-run': lazyRenderer(() => import('$lib/components/workflows/WorkflowRunSurface.svelte')),
} satisfies Record<Exclude<ActiveSurfaceKind, 'chat'>, SurfaceRenderer>;

export const WORKSPACE_WINDOW_ADD_LABELS = {
	git: () => m.workspace_open_surface({ surface: m.workspace_surface_git_workbench() }),
	'git-history': () => m.workspace_open_surface({ surface: m.workspace_surface_git_history() }),
	'git-compare': () => m.workspace_open_surface({ surface: m.workspace_surface_git_compare() }),
	files: () => m.workspace_open_surface({ surface: m.workspace_surface_files() }),
	commit: () => m.workspace_open_surface({ surface: m.workspace_surface_commit() }),
	'pull-requests': () => m.workspace_open_surface({ surface: m.workspace_surface_pull_requests() }),
	'chat-map': m.workspace_open_chat_map,
	'chat-canvas': m.workspace_open_chat_canvas,
	'chat-board': m.workspace_open_chat_board,
	tickets: () => m.workspace_open_surface({ surface: m.tickets_title() }),
	usage: () => m.workspace_open_surface({ surface: m.workspace_surface_usage() }),
} satisfies Record<PortableSingletonKind, SurfaceLabel>;
