export type AcceptanceBackend = 'local' | 'remote-controller-dials' | 'remote-executor-dials';

export interface AcceptanceViewport {
  readonly width: number;
  readonly height: number;
}

export interface AcceptanceScenario {
  readonly id: string;
  readonly title: string;
  readonly expectation: string;
  readonly viewport: AcceptanceViewport;
  readonly backend?: AcceptanceBackend;
  readonly binaries?: readonly ('claude' | 'codex' | 'opencode' | 'pi' | 'git' | 'node')[];
  readonly paths: readonly string[];
  readonly gaps?: readonly { paths: readonly string[]; message: string }[];
}

export interface ScenarioSelection {
  scenarios: { id: string; reasons: string[] }[];
  gaps: string[];
}

export const baselineScenarioId = 'chat-send';

const DESKTOP = { width: 1440, height: 900 };
const PHONE = { width: 390, height: 844 };

function rustModule(owner: string, pattern: string): string[] {
  const path = `crates/garcon-${owner}/src/${pattern}`;
  return [path + '.rs', path + '/**'];
}

export const scenarios: readonly AcceptanceScenario[] = [
  {
    id: 'chat-send',
    title: 'Send a chat message',
    expectation:
      'Send by button, then press Enter for the next message. Each gets one reply.',
    viewport: DESKTOP,
    gaps: [
      {
        paths: [
          'web/src/lib/components/chat/{ChatActionDialogs.svelte,chat-action*.ts}',
          'web/src/lib/components/{sidebar/SidebarChatMenu,layout/CurrentChatMenuItems}.svelte',
          'web/src/lib/api/{chats,chat-clear}.ts', 'web/src/lib/chat/conversation/*clear*',
          'web/src/lib/components/chat/*Clear*', 'web/src/lib/components/sidebar/*delete*',
          'crates/garcon-http/src/routes/{chat_commands/control,chat_export}.rs',
          'crates/garcon-execution/src/session_commands/delete.rs', ...rustModule('ledger', 'clear'),
          'crates/garcon-contract/src/chat_{clear,export*}.rs',
          'contract/chat-{clear,export*}.ts', 'crates/garcon-cli/src/commands/chat_export.rs',
        ],
        message: 'Chat clear, export and delete need separate checks.',
      },
      {
        paths: ['web/src/lib/{workspace,components/workspace}/**'],
        message: 'Workspace window management needs a separate check.',
      },
      {
        paths: ['web/src/lib/components/rich-text/**'],
        message: 'Rich text formatting needs a separate check. Chat send shows plain messages.',
      },
      {
        paths: [
          'web/src/lib/{browser,components/browser}/**', 'web/src/lib/api/browser*.ts',
          ...rustModule('runtime', 'browser'), 'crates/garcon-http/src/routes/browser.rs',
          'crates/garcon-http/src/ws/browser_preview*',
        ],
        message: 'The browser panel has no recorded journey. Verify it manually.',
      },
    ],
    paths: [
      ...rustModule('http', 'routes/{chat_commands,chat_details,chat_export,chat_handoff,chat_messages,chat_order,chat_parent,chat_read,chat_rows,chat_snapshot,chat_tags,chats,commands,combined_messages,session_name}*'),
      ...rustModule('execution', '{attachment,chat,command,delegated,fork,managed,project,recent,working}*'),
      'crates/garcon-execution/src/{event_bus,listener_dispatch,execution_*,transcript_*,registered_*}.rs',
      'crates/garcon-http/src/routes/{workspace_reads,title_generation,transcript_history_error,recorded_refusals}.rs',
      ...rustModule('chats', '{carryover,handoff,metadata,store,token,transcript,workspace}*'),
      'web/src/lib/components/chat/composer/**',
      'web/src/lib/components/chat/*',
      'web/src/lib/components/chat/transcript/**',
      'web/src/lib/components/rich-text/**',
      'web/src/lib/chat/{actions,sessions,transcript}/**',
      'web/src/lib/chat/sync/{chat-processing*,conversation*,ports*}',
      'web/src/lib/chat/sync/handlers/**',
      'web/src/lib/chat/conversation/**',
      'web/src/lib/{browser,components/browser}/**',
      'crates/garcon-runtime/src/browser*',
      'crates/garcon-runtime/src/browser/**',
      'crates/garcon-http/src/routes/browser.rs',
      'web/src/lib/api/{browser,commands,chat-clear}.ts',
      'crates/garcon-ledger/**',
      ...rustModule('execution', '{turn,accepted,session}*'),
      ...rustModule('chats', '{agent,chat,script_invocations}*'),
      ...rustModule('http', 'server_event_wiring*'),
      'web/src/lib/chat/composer/**',
      'web/src/lib/api/chats.ts',
      'crates/garcon-execution/src/start_commands.rs',
      'crates/garcon-execution/src/start_commands/**',
    ],
  },
  {
    id: 'queue-edit',
    title: 'Edit the message queue',
    expectation:
      'Edit one queued message and remove another. Only the edited message should be delivered.',
    viewport: DESKTOP,
    paths: [
      'contract/queue-state*.ts',
      'crates/garcon-contract/src/queue_state*.rs',
      'web/src/lib/components/chat/queue/**',
      'crates/garcon-execution/src/queue*.rs',
      'web/src/lib/chat/sync/handlers/queue*.ts',
      'web/src/lib/chat/conversation/*queue*.ts',
      'web/src/lib/chat/transcript/*queue*.ts',
      'crates/garcon-execution/src/accepted_input_handler.rs',
      'web/src/lib/chat/conversation/submission-routes.ts',
      'web/src/lib/api/chats.ts',
      'contract/chat-execution-control.ts',
      'crates/garcon-execution/src/queue_drainer/**',
      'crates/garcon-http/src/routes/chat_commands.rs',
      'crates/garcon-http/src/routes/chat_commands/control.rs',
    ],
  },
  {
    id: 'steer-and-stop',
    binaries: ['codex', 'node'],
    title: 'Steer and stop a running turn',
    expectation:
      'Steer the active turn. Stop should return the chat to idle and keep both messages.',
    viewport: DESKTOP,
    gaps: [
      {
        paths: ['crates/garcon-agent-{pi,opencode}/src/**/*steer*.rs'],
        message: 'Steering uses Codex. Verify Pi and OpenCode steering separately.',
      },
    ],
    paths: [
      'web/src/lib/chat/composer/composer-shortcuts.ts',
      'web/src/lib/chat/composer/preference-definitions.ts',
      'web/src/lib/chat/conversation/conversation-turn-stop.ts',
      'web/src/lib/chat/conversation/conversation-lifecycle-state.svelte.ts',
      'web/src/lib/components/chat/composer/ComposerStatusBar.svelte',
      'web/src/lib/components/chat/queue/QueuedInputTrayRow.svelte',
      'web/src/lib/api/chats.ts',
      'contract/chat-stop.ts',
      'web/src/lib/chat/conversation/*steer*.ts',
      'crates/garcon-execution/src/accepted_input_handler.rs',
      'crates/garcon-execution/src/accepted_input_handler/steer.rs',
      'crates/garcon-agent*/src/**/*steer*.rs',
      'crates/garcon-execution/src/steer*.rs',
      'crates/garcon-execution/src/steer_commands/**',
      'crates/garcon-execution/src/steer_file_context/**',
      'crates/garcon-execution/src/queued_steer_delivery.rs',
      'crates/garcon-http/src/routes/chat_commands/steer.rs',
      'crates/garcon-http/src/routes/chat_commands/control.rs',
    ],
  },
  {
    id: 'chat-switching',
    title: 'Switch between chats',
    expectation:
      'Rapid A/B/A switching keeps each chat draft and leaves the composer and the dock in place.',
    viewport: DESKTOP,
    paths: [
      'web/src/lib/components/workspace/**',
      'web/src/lib/workspace/**',
      'web/src/lib/components/layout/AppShell.svelte',
      ...rustModule('http', 'server_event_wiring*'),
      ...rustModule('controller', 'chat_surface*'),
      'web/src/lib/components/layout/app-shell-chat-navigation.ts',
      'web/src/lib/components/layout/app-shell-chat-navigation-controller.svelte.ts',
      'web/src/lib/components/layout/app-shell-route-sync.svelte.ts',
      'web/src/lib/chat/actions/chat-navigation.ts',
      'web/src/lib/chat/composer/chat-draft-store.svelte.ts',
      'web/src/lib/chat/sync/handlers/sidebar.ts',
      'web/src/lib/components/sidebar/*',
    ],
  },
  {
    id: 'chat-maintenance',
    title: 'Reload and archive a chat',
    expectation: 'Recover the conversation from native history and reopen it in Archived.',
    viewport: DESKTOP,
    binaries: ['claude'],
    paths: [
      'integration-tests/acceptance/native-chat.ts',
      'web/src/lib/components/chat/chat-action-controller.svelte.ts',
      'web/src/lib/components/layout/CurrentChatMenuItems.svelte',
      'web/src/lib/chat/**/*{archive,reload}*.ts',
      'web/src/lib/components/chat/*{Reload,reload}*',
      'crates/garcon-http/src/ws/chat_reload.rs',
      'crates/garcon-ledger/src/reload.rs',
      'crates/garcon-stores/src/settings/chat_order_store.rs',
      'crates/garcon-http/src/routes/chat_order.rs',
    ],
  },
  {
    id: 'reconnect',
    title: 'Reconnect and reload',
    expectation:
      'Recover a reply missed during connection loss. Reload should show each message once.',
    viewport: DESKTOP,
    paths: [
      'web/src/routes/+layout.svelte',
      ...rustModule('http', '{browser_hub,ws}*'),
      'web/src/lib/ws/**',
      'web/src/lib/chat/sync/reconnect-coordinator.svelte.ts',
      'web/src/lib/chat/sync/router.svelte.ts',
      'web/src/lib/chat/conversation/conversation-snapshot-load.ts',
      'web/src/lib/app/foreground-recovery-coordinator.ts',
      'web/src/lib/components/auth/ReauthenticationOverlay.svelte',
    ],
  },
  {
    id: 'mobile-sidebar',
    title: 'Phone viewport',
    expectation:
      'Scroll to the last chat in the drawer and open it.',
    viewport: PHONE,
    paths: [
      'web/src/lib/components/layout/app-shell-mobile-drawer.ts',
      'web/src/lib/components/layout/mobile-viewport.ts',
      'web/src/lib/components/layout/mobile-viewport-binding.ts',
      'web/src/lib/components/workspace/BottomTabBar.svelte',
      'web/src/lib/components/workspace/mobile-workspace-tabs.ts',
      'web/src/lib/workspace/mobile-presentation-planner.ts',
      'web/src/lib/components/sidebar/*',
      'web/src/lib/sidebar/display/**',
      'web/src/lib/sidebar/projects/**',
    ],
  },
  {
    id: 'files-edit',
    title: 'Edit a text file',
    expectation: 'Save an edit. Opening invalid UTF-8 must show an error and preserve the original bytes.',
    viewport: DESKTOP,
    paths: [
      'contract/file-contracts*.ts',
      ...rustModule('contract', 'file_contracts*'),
      'web/src/lib/files/**',
      'web/src/lib/components/files/**',
      'web/src/lib/highlighting/**',
      'web/src/lib/api/files*.ts',
      ...rustModule('http', 'routes/files*'),
      'crates/garcon-http/src/routes/folders*.rs',
      ...rustModule('runtime', 'files*'),
      'crates/garcon-interface/src/files*.rs',
      'web/src/lib/chat/file-links/**',
    ],
  },
  {
    id: 'git-changes',
    title: 'Rename and commit',
    expectation: 'Unstage both sides of a rename, stage them again and commit the new name.',
    viewport: DESKTOP,
    binaries: ['git'],
    gaps: [
      {
        paths: [
          'web/src/lib/components/pr/**', 'web/src/lib/api/pull-requests*.ts',
          'web/src/lib/git/pull-requests/**', 'web/src/lib/api/gh.ts',
          'crates/garcon-http/src/routes/gh.rs', ...rustModule('runtime', 'gh'),
        ],
        message: 'The pull requests view needs a separate check. The clip shows a local commit.',
      },
      {
        paths: ['web/src/lib/**/*{Worktree,worktree}*', 'crates/garcon-runtime/src/git/worktree*.rs'],
        message: 'Worktree creation and switching need a separate check.',
      },
    ],
    paths: [
      'contract/git*.ts',
      ...rustModule('contract', 'git*'),
      'web/src/lib/git/**',
      'web/src/lib/components/git/**',
      'web/src/lib/components/pr/**',
      'web/src/lib/api/git*.ts',
      'web/src/lib/api/gh*.ts',
      'web/src/lib/api/pull-requests*.ts',
      ...rustModule('http', 'routes/git*'),
      ...rustModule('http', 'routes/gh*'),
      ...rustModule('runtime', 'git*'),
      ...rustModule('runtime', 'gh*'),
      'crates/garcon-interface/src/git*.rs',
      ...rustModule('executor', 'git_rpc_server*'),
    ],
  },
  {
    id: 'terminal',
    title: 'Keep terminal output',
    expectation: 'Run a command and reload. The same terminal should retain its output.',
    viewport: DESKTOP,
    paths: [
      'contract/terminal*.ts',
      ...rustModule('contract', 'terminal*'),
      'web/src/lib/terminal/**',
      'web/src/lib/components/terminal/**',
      'web/src/lib/api/terminals*.ts',
      ...rustModule('http', 'routes/terminals*'),
      ...rustModule('runtime', 'terminals*'),
      'crates/garcon-interface/src/terminals*.rs',
      ...rustModule('executor', 'terminal_rpc_server*'),
      ...rustModule('http', 'terminal_controller'),
    ],
  },
  {
    id: 'settings',
    title: 'Remember a preference',
    expectation: 'Enable transcript search and Shift+Enter to send. Both should survive a reload.',
    viewport: DESKTOP,
    gaps: [
      {
        paths: [
          'contract/usage.ts', 'web/src/lib/{usage,components/usage}/**', 'web/src/lib/api/usage*.ts',
          'crates/garcon-*/src/usage*.rs', 'crates/garcon-agents-common/src/usage/**',
          'crates/garcon-http/src/routes/usage.rs',
        ],
        message: 'Usage reports and pricing need a separate check.',
      },
      {
        paths: [
          'web/src/lib/notifications/**', 'web/src/lib/components/settings/*{Notification,Telegram,telegram}*',
          'web/src/lib/{events,stores,ws,native}/*notification*', 'crates/garcon-http/src/routes/telegram.rs',
          'crates/garcon-stores/src/telegram*.rs', ...rustModule('controller', 'telegram'),
        ],
        message: 'Telegram and other notifications need a separate delivery check.',
      },
    ],
    paths: [
      'crates/garcon-http/src/routes/telegram.rs',
      'web/src/lib/components/settings/**',
      'web/src/lib/theme/**',
      'web/src/lib/usage/**',
      'web/src/lib/components/usage/**',
      'web/src/lib/notifications/**',
      'web/src/lib/api/settings*.ts',
      'web/src/lib/api/usage*.ts',
      ...rustModule('http', 'routes/app_settings*'),
      'crates/garcon-http/src/routes/usage*.rs',
      ...rustModule('stores', 'settings*'),
      ...rustModule('stores', 'telegram*'),
      ...rustModule('controller', 'remote_settings*'),
      ...rustModule('controller', 'telegram*'),
      'crates/garcon-execution/src/usage*.rs',
    ],
  },
  {
    id: 'tickets',
    title: 'Create a ticket',
    expectation: 'Save a title and description, then reopen the ticket after reloading.',
    viewport: DESKTOP,
    paths: [
      'web/src/lib/components/settings/Ticket*',
      'contract/{ticket,garcon-ticket}*.ts',
      'crates/garcon-contract/src/{ticket,garcon_ticket}*.rs',
      'web/src/lib/tickets/**',
      'web/src/lib/components/tickets/**',
      'web/src/lib/api/ticket*.ts',
      ...rustModule('http', 'routes/ticket*'),
      ...rustModule('http', 'routes/chat_ticket*'),
      ...rustModule('stores', 'tickets*'),
      'crates/garcon-execution/src/ticket*.rs',
      ...rustModule('interface', 'ticket*'),
      'crates/garcon-http/src/ticket_http.rs',
    ],
  },
  {
    id: 'search',
    title: 'Find a conversation',
    expectation: 'Search for observatory and jump to the older matching message.',
    viewport: DESKTOP,
    paths: [
      'web/src/lib/components/sidebar/search/**',
      'web/src/lib/components/settings/TranscriptSearch*',
      'contract/chat-search*.ts',
      'crates/garcon-contract/src/chat_search*.rs',
      'web/src/lib/sidebar/search/**',
      ...rustModule('http', 'routes/chat_search*'),
      ...rustModule('http', 'routes/saved_searches*'),
      ...rustModule('controller', 'search*'),
      'crates/garcon-search/**',
    ],
  },
  {
    id: 'remote-executor',
    title: 'Recover a remote edit',
    expectation: 'Keep an offline edit and save it on the reconnected worker only.',
    viewport: DESKTOP,
    backend: 'remote-controller-dials',
    paths: [
      'web/src/lib/components/settings/*Executor*',
      'contract/executor*.ts',
      ...rustModule('contract', 'executor*'),
      'web/src/lib/executors/**',
      'web/src/lib/components/executors/**',
      'web/src/lib/project-paths/**',
      'web/src/lib/components/project-paths/**',
      'web/src/lib/api/executor*.ts',
      'web/src/lib/api/project*.ts',
      ...rustModule('http', 'routes/executor*'),
      ...rustModule('http', 'routes/project*'),
      ...rustModule('runtime', 'projects*'),
      ...rustModule('stores', 'executors*'),
      'crates/garcon-execution/src/executor*.rs',
      ...rustModule('execution', 'runtime_router*'),
      'crates/garcon-{executor,link,remote-client}/**',
    ],
  },
  {
    id: 'sign-in',
    title: 'Sign in to the workspace',
    expectation: 'Submit the isolated account and open its saved conversation.',
    viewport: DESKTOP,
    paths: [
      'contract/{auth,ws-auth}*.ts',
      'crates/garcon-contract/src/{auth,ws_auth}*.rs',
      'web/src/lib/auth/**',
      'web/src/lib/components/auth/**',
      'web/src/lib/onboarding/**',
      'web/src/lib/components/onboarding/**',
      'web/src/routes/{login,setup}/**',
      'web/src/lib/api/auth*.ts',
      ...rustModule('http', 'routes/auth*'),
      ...rustModule('stores', 'auth*'),
      ...rustModule('http', 'auth_body'),
    ],
  },
  {
    id: 'new-chat-model',
    title: 'Choose a model',
    expectation: 'Choose Release Writer instead of the default model and verify that it answers.',
    viewport: DESKTOP,
    gaps: [
      {
        paths: ['web/src/lib/{onboarding,components/onboarding}/**'],
        message: 'Onboarding is skipped when starting a configured chat.',
      },
      {
        paths: ['crates/garcon-agent-direct/src/{anthropic*,*responses*}.rs'],
        message: 'Only Chat Completions is shown. Verify Anthropic and Responses API turns separately.',
      },
    ],
    paths: [
      ...rustModule('http', 'routes/cli_updates'),
      'contract/{model,api-provider,provider-proxy,agent-auth}*.ts',
      'crates/garcon-contract/src/{model,api_provider,provider_proxy,agent_auth}*.rs',
      'web/src/lib/agents/**',
      'web/src/lib/api-providers/**',
      'web/src/lib/components/model-selector/**',
      'web/src/lib/components/chat/new-chat/**',
      'web/src/lib/chat/new-chat/**',
      'web/src/lib/components/settings/{Agent*,Api*,*Agents*,*Provider*,*Generation*}',
      'web/src/lib/api/agent*.ts',
      'web/src/lib/api/api-provider*.ts',
      'web/src/lib/api/model*.ts',
      ...rustModule('http', 'routes/agent*'),
      ...rustModule('http', 'routes/api_provider*'),
      ...rustModule('http', 'routes/models*'),
      ...rustModule('http', 'routes/generation*'),
      ...rustModule('stores', 'api_providers*'),
      'crates/garcon-controller/src/provider_configuration*.rs',
      ...rustModule('execution', 'agent*'),
      ...rustModule('execution', 'generation*'),
      'crates/garcon-execution/src/catalog*.rs',
      'crates/garcon-execution/src/model*.rs',
      ...rustModule('runtime', 'providers*'),
      ...rustModule('runtime', 'agents*'),
      'crates/garcon-agent-direct/**',
    ],
  },
  {
    id: 'snippets',
    title: 'Use text and script snippets',
    expectation: 'Enable the workflow script for new chats, then expand and send a text snippet by alias.',
    viewport: DESKTOP,
    gaps: [
      {
        paths: ['crates/garcon-chats/src/script_invocations*', 'crates/garcon-chats/src/script_invocations/**'],
        message: 'Script timeout feedback still needs manual verification.',
      },
    ],
    paths: [
      'contract/{preamble,script-permission,chat-preamble}*.ts',
      ...rustModule('contract', '{preamble,script_permission,chat_preamble}*'),
      'web/src/lib/preambles/**',
      ...rustModule('controller', 'chat_surface/agent_commands/scripts'),
      'web/src/lib/components/preambles/**',
      'web/src/lib/snippets/**',
      'web/src/lib/prompt-editor/**',
      'web/src/lib/components/prompt-editor/**',
      'web/src/lib/api/preamble*.ts',
      'web/src/lib/api/chat-preamble*.ts',
      'web/src/lib/api/prompt*.ts',
      'web/src/lib/api/script*.ts',
      ...rustModule('http', 'routes/preamble*'),
      ...rustModule('http', 'routes/chat_preamble*'),
      ...rustModule('http', 'routes/script*'),
      ...rustModule('http', 'routes/prompt*'),
      ...rustModule('stores', 'preambles*'),
      ...rustModule('controller', 'script*'),
      'crates/garcon-execution/src/preamble*.rs',
      ...rustModule('execution', 'refine*'),
      'crates/garcon-runtime/src/scripts*.rs',
      ...rustModule('chats', '{script,preambles}*'),
      'crates/garcon-{script,js,monty-worker,eval-client,eval-protocol}/**',
    ],
  },
  {
    id: 'workflows',
    title: 'Run a workflow',
    expectation: 'Start a workflow and see the completed step and its answer.',
    viewport: DESKTOP,
    paths: [
      'web/src/lib/components/sidebar/{SidebarRun*,*Workflow*,sidebar-workflow*}',
      'crates/garcon-chats/src/workflow_ticket_operations/**',
      'contract/workflow*.ts',
      ...rustModule('contract', 'workflow*'),
      'web/src/lib/workflows/**',
      'web/src/lib/components/workflows/**',
      'web/src/lib/api/workflow*.ts',
      ...rustModule('http', 'routes/workflow*'),
      ...rustModule('stores', 'workflows*'),
      ...rustModule('controller', 'workflows*'),
      ...rustModule('execution', 'workflow*'),
      'crates/garcon-workflows/**',
    ],
  },
  {
    id: 'schedules',
    title: 'Run a scheduled prompt',
    expectation: 'When the weekly report is due, its prompt and reply should appear in the chat.',
    viewport: DESKTOP,
    paths: [
      'web/src/lib/components/settings/{Scheduled*,scheduled-*}',
      'web/src/lib/components/chat/Scheduled*',
      'contract/{schedule,garcon-schedule,tool-schedule}*.ts',
      'crates/garcon-contract/src/{schedule,garcon_schedule,tool_schedule}*.rs',
      'web/src/lib/scheduling/**',
      'web/src/lib/components/scheduled-prompts/**',
      'web/src/lib/api/scheduled*.ts',
      ...rustModule('http', 'routes/scheduled*'),
      ...rustModule('stores', 'scheduled*'),
      ...rustModule('controller', 'scheduled*'),
      ...rustModule('execution', 'scheduled*'),
      'crates/garcon-chats/src/agent_schedule*',
    ],
  },
  {
    id: 'public-share',
    title: 'Review a public chat',
    expectation: 'Open the shared chat without signing in. Private answers and drafts should stay out.',
    viewport: DESKTOP,
    paths: [
      'contract/share-types*.ts',
      'crates/garcon-contract/src/share_types*.rs',
      'web/src/lib/components/chat/{Share*,shared-*}',
      'web/src/lib/api/shares*.ts',
      ...rustModule('http', 'routes/shares*'),
      ...rustModule('stores', 'shares*'),
      ...rustModule('chats', 'shares'),
      'web/src/routes/shared/**',
    ],
  },
  {
    id: 'chat-views',
    title: 'Organize chats',
    expectation: 'Open the release plan from the Review column of the chat board.',
    viewport: DESKTOP,
    gaps: [
      {
        paths: [
          'web/src/lib/components/chat-canvas/**', 'web/src/lib/chat-canvas/**',
          'web/src/lib/api/chat-canvases*.ts', 'contract/chat-canvas*.ts',
          'crates/garcon-*/src/**/chat_canva*', 'crates/garcon-*/src/**/chat_canva*/**',
        ],
        message: 'Chat canvas needs a separate check. The clip shows the board.',
      },
      {
        paths: ['web/src/lib/components/chat-map/**', 'web/src/lib/chat-map/**'],
        message: 'Chat map needs a separate check. The clip shows the board.',
      },
    ],
    paths: [
      'contract/{chat-board,chat-canvas}*.ts',
      'crates/garcon-contract/src/{chat_board,chat_canvas}*.rs',
      'web/src/lib/chat-board/**',
      'web/src/lib/chat-canvas/**',
      'web/src/lib/chat-map/**',
      'web/src/lib/components/chat-board/**',
      'web/src/lib/components/chat-canvas/**',
      'web/src/lib/components/chat-map/**',
      'web/src/lib/api/chat-board*.ts',
      'web/src/lib/api/chat-canvases*.ts',
      ...rustModule('http', 'routes/chat_board*'),
      ...rustModule('http', 'routes/chat_canvases*'),
      ...rustModule('stores', 'chat_board*'),
      ...rustModule('stores', 'chat_canvas*'),
    ],
  },
  {
    id: 'permissions',
    title: 'Decide a request',
    expectation: 'Allow a draft, deny publication and choose Review. Only the draft should exist.',
    viewport: DESKTOP,
    binaries: ['claude'],
    gaps: [
      {
        paths: ['crates/garcon-agent-opencode/src/**/*{permission,approval,question}*.rs'],
        message: 'Permissions use Claude. Verify OpenCode permissions separately.',
      },
      {
        paths: ['crates/garcon-agent-codex/src/**/*{permission,approval}*.rs', 'crates/garcon-agent-codex/src/**/approvals/**'],
        message: 'Permissions use Claude. Verify Codex approvals separately.',
      },
    ],
    paths: [
      'web/src/lib/components/chat/transcript/{Permission*,*Question*,ScriptApproval*}',
      'contract/ask-user-question*',
      'crates/garcon-contract/src/ask_user_question*',
      'web/src/lib/permissions/**',
      'crates/garcon-execution/src/session_commands/permission.rs',
      'crates/garcon-ledger/src/service/permissions.rs',
      'web/src/lib/chat/sync/handlers/permission*.ts',
      'web/src/lib/chat/conversation/*{permission,question}*.ts',
      'crates/garcon-agent*/src/**/*{permission,approval,question}*.rs',
      'crates/garcon-agent*/src/**/approvals/**',
      'web/src/lib/components/permissions/**',
      'web/src/lib/components/chat/ScriptSessionGrants.svelte',
    ],
  },
  {
    id: 'tool-rendering',
    title: 'Review tool activity',
    expectation: 'Follow a command, a read and an edit. Verify the final file content.',
    viewport: DESKTOP,
    binaries: ['claude'],
    gaps: [
      {
        paths: ['crates/garcon-agents-acp/**'],
        message: 'garcon-agents-acp has no recorded ACP provider turn. Verify the affected integration separately.',
      },
      {
        paths: ['crates/garcon-agent-{codex,opencode,pi}/src/**/*{converter,tool_use}*.rs'],
        message: 'Tool rendering uses Claude. Verify the tool activity of the changed agent separately.',
      },
      ...['amp', 'antigravity', 'cursor', 'factory', 'fx', 'shell'].map(agent => ({
        paths: ['crates/garcon-agent-' + agent + '/**'],
        message: agent + ' has no recorded provider turn. Tool rendering uses Claude.',
      })),
    ],
    paths: [
      'web/src/lib/components/chat/transcript/*{Tool,tool}*',
      'contract/tool-result*',
      'web/src/lib/chat/tools/**',
      'web/src/lib/components/chat/tools/**',
      'crates/garcon-contract/src/chat_types/tool_use*',
      'crates/garcon-agent-*/src/**/*converter*.rs',
      'crates/garcon-agent-*/src/**/converter/**',
      'crates/garcon-agents-{common,acp}/**',
      'crates/garcon-agent-{amp,antigravity,cursor,factory,fx,shell}/**',
    ],
  },
  {
    id: 'fork-handoff',
    title: 'Fork a conversation',
    expectation: 'Continue with the same history in a fork and leave the original chat unchanged.',
    viewport: DESKTOP,
    binaries: ['claude'],
    gaps: [
      {
        paths: [
          'web/src/lib/chat/**/*handoff*', 'web/src/lib/components/chat/*Handoff*', 'contract/*handoff*.ts',
          'crates/garcon-*/src/**/*handoff*.rs', 'crates/garcon-*/src/**/*handoff*/**',
        ],
        message: 'The fork stays with Claude. Cross-agent handoff needs a separate check.',
      },
      {
        paths: ['crates/garcon-agent-{codex,opencode}/src/**/*fork*.rs'],
        message: 'The fork stays with Claude. Verify Codex and OpenCode forks separately.',
      },
    ],
    paths: [
      'integration-tests/acceptance/native-chat.ts',
      'web/src/lib/components/chat/chat-action-controller.svelte.ts',
      'web/src/lib/chat/**/*{fork,handoff}*.ts',
      'contract/*{fork,handoff}*.ts',
      'crates/garcon-contract/src/**/*{fork,handoff}*.rs',
      'crates/garcon-agent-claude/src/*fork*.rs',
      'crates/garcon-agents-common/src/forking*',
      'crates/garcon-agents-common/src/forking/**',
      'crates/garcon-chats/src/**/*handoff*.rs',
      'crates/garcon-chats/src/handoff_artifact/**',
      'crates/garcon-execution/src/*handoff*/**',
      'web/src/lib/components/chat/*Handoff*.svelte',
      'crates/garcon-execution/src/**/*{fork,handoff}*.rs',
      'crates/garcon-controller/src/chat_surface/fork_handoff.rs',
      'crates/garcon-http/src/routes/**/*handoff*.rs',
    ],
  },
  {
    id: 'provider-claude',
    title: 'Continue with Claude',
    expectation: 'Send a follow-up through the pinned Claude CLI and verify its answer.',
    viewport: DESKTOP,
    binaries: ['claude'],
    paths: [
      'crates/garcon-agent-claude/**',
      'integration-tests/acceptance/provider.ts',
      'integration-tests/support/scripted-claude*.ts',
    ],
  },
  {
    id: 'provider-codex',
    title: 'Continue with Codex',
    expectation: 'Send a follow-up through the pinned Codex CLI and verify its answer.',
    viewport: DESKTOP,
    binaries: ['codex', 'node'],
    paths: [
      'crates/garcon-agent-codex/**',
      'integration-tests/acceptance/provider.ts',
      'integration-tests/support/scripted-codex*.ts',
    ],
  },
  {
    id: 'provider-pi',
    title: 'Continue with Pi',
    expectation: 'Send a follow-up through the pinned Pi CLI and verify its answer.',
    viewport: DESKTOP,
    binaries: ['pi', 'node'],
    paths: [
      'crates/garcon-agent-pi/**',
      'integration-tests/acceptance/provider.ts',
      'integration-tests/support/scripted-pi*.ts',
    ],
  },
  {
    id: 'provider-opencode',
    title: 'Continue with OpenCode',
    expectation: 'Send a follow-up through the pinned OpenCode CLI and verify its answer.',
    viewport: DESKTOP,
    binaries: ['opencode', 'codex', 'node'],
    paths: [
      'crates/garcon-agent-opencode/**',
      'integration-tests/acceptance/provider.ts',
      'integration-tests/support/scripted-opencode*.ts',
    ],
  },
];

export const coverage = {
  representativeScenarios: ['chat-send', 'chat-switching', 'mobile-sidebar'],
  foundationPaths: [
    'web/messages/*.json',
    'web/src/app.html',
    'web/src/app.css',
    'web/src/hooks.client.ts',
    'web/vite.config.ts',
    'web/src/routes/*',
    'web/src/routes/chat/**',
    'crates/garcon-http/src/routes/static.rs',
    'web/src/lib/components/layout/**',
    'web/src/lib/components/ui/**',
    'web/src/lib/components/shared/**',
    'web/src/lib/app/**',
    'web/src/lib/stores/**',
    'web/src/lib/api/client.ts',
    'web/src/lib/api/request-error-message.ts',
    'web/src/lib/ws/**',
    'web/src/lib/events/**',
    'web/src/lib/utils/**',
    'web/src/app.d.ts',
    'web/src/service-worker/**',
    'web/static/{icons,licenses}/**',
    'web/static/{robots.txt,site.webmanifest}',
    'web/src/lib/{assets,context,deployment,layout,native,overlays,types,workspace}/**',
    'web/src/lib/components/{icons,virtual,workspace}/**',
    'web/src/lib/i18n/**',
    'web/src/lib/paraglide/**',
    'web/src/lib/virt/**',
    'contract/**',
    'crates/garcon-{base,ipc,outbound,tls,cli}/**',
    'crates/garcon-contract/**',
    'crates/garcon-{controller,execution,interface,runtime,http,chats,stores}/Cargo.toml',
    'crates/garcon-{controller,execution,interface,runtime,http,chats,stores}/src/*.rs',
    'crates/garcon-controller/{examples,src/attention_tracker,src/execution,src/server,src/workspace_features}/**',
    'crates/garcon-controller/src/help.txt',
    'crates/garcon-execution/tools/**',
    'crates/garcon-http/scripts/**',
    'crates/garcon-http/src/{cli_listener,controller_cli_routes,http_route,json_codec,listener,route_error}/**',
    'crates/garcon-interface/src/{errors,testing,versioned_settings}/**',
    'crates/garcon-stores/src/private_sqlite/**',
    'integration-tests/acceptance/**',
    'integration-tests/support/**',
  ],
  productRoots: ['web/', 'contract/', 'crates/'],
  nonProductPaths: [
    '**/__tests__/**',
    '**/*.test.*',
    '**/*.spec.*',
    '**/tests/**',
    '**/tests.rs',
    '**/*_tests.rs',
    'web/src/test/**',
    'crates/garcon-bench/**',
    'crates/garcon-cases/**',
    'crates/garcon-composition-tests/**',
    'crates/garcon-test-doubles/**',
    'crates/garcon-xtask/**',
  ],
} as const;

const compile = (globs: readonly string[]) => globs.map(pattern => new Bun.Glob(pattern));

const matchesAny = (matchers: readonly Bun.Glob[], path: string): boolean =>
  matchers.some(matcher => matcher.match(path));

const compiledScenarios = scenarios.map(scenario => ({ id: scenario.id, matchers: compile(scenario.paths) }));
const coverageGaps = scenarios.flatMap(scenario => (scenario.gaps ?? []).map(gap => ({
  message: gap.message, matchers: compile(gap.paths),
})));
const generalSurfaces = compile([
  'web/src/lib/chat/{actions,sessions}/**',
  'crates/garcon-chats/src/{handoff_artifact*,store/mutations/handoff}.rs',
  'crates/garcon-chats/src/handoff_artifact/**',
  'crates/garcon-execution/src/fork*.rs',
  'crates/garcon-execution/src/fork*/**',
  'crates/garcon-http/src/routes/{chat_order,chat_handoff*,chat_commands/fork_handoff*}.rs',
  'crates/garcon-stores/src/settings/chat_order_store.rs',
  'crates/garcon-ledger/src/reload.rs',
  'web/src/lib/chat/{sync/handlers,conversation,transcript}/**',
  'web/src/lib/components/chat/*',
  'web/src/lib/components/chat/transcript/**',
  'web/src/lib/components/settings/**',
  'crates/garcon-execution/src/accepted_input_handler*',
  'crates/garcon-execution/src/accepted_input_handler/**',
]);
const foundation = compile(coverage.foundationPaths);
const nonProduct = compile(coverage.nonProductPaths);

function uncoveredProductFile(path: string): boolean {
  return coverage.productRoots.some(root => path.startsWith(root));
}

export function selectScenarios(paths: readonly string[]): ScenarioSelection {
  const reasons = new Map<string, string[]>();
  const gaps: string[] = [];
  const direct = new Map<string, number>();
  const select = (ids: readonly string[], reason: string): void => {
    for (const id of ids) reasons.set(id, [...(reasons.get(id) ?? []), reason]);
  };
  for (const path of new Set(paths)) {
    const implementation = scenarios.find(({ id }) => path === `integration-tests/tests/acceptance/${id}.test.ts`);
    if (implementation) {
      direct.set(implementation.id, (direct.get(implementation.id) ?? 0) + 1);
      select([implementation.id], path);
      continue;
    }
    if (matchesAny(nonProduct, path)) continue;
    const matches = compiledScenarios
      .filter(({ matchers }) => matchesAny(matchers, path))
      .map(({ id }) => id);
    const owners = matches.length > 1 && matchesAny(generalSurfaces, path)
      ? matches.filter(id => id !== 'chat-send' && id !== 'settings')
      : matches;
    const isFoundation = matchesAny(foundation, path) && (owners.length === 0 || path.startsWith('web/'));
    for (const id of owners) {
      direct.set(id, (direct.get(id) ?? 0) + 1);
    }
    select(owners, path);
    for (const gap of coverageGaps) {
      if (matchesAny(gap.matchers, path)) gaps.push(gap.message);
    }
    if (isFoundation) select(coverage.representativeScenarios, `${path} (shared foundation)`);
    if (owners.length === 0 && !isFoundation && uncoveredProductFile(path)) {
      select([baselineScenarioId], `${path} (no scenario covers it)`);
      gaps.push(`${path} has no acceptance scenario; the baseline scenario "${baselineScenarioId}" runs instead.`);
    }
  }
  return {
    scenarios: scenarios
      .filter(({ id }) => reasons.has(id))
      .sort((a, b) => (direct.get(b.id) ?? 0) - (direct.get(a.id) ?? 0))
      .map(({ id }) => ({ id, reasons: [...new Set(reasons.get(id)!)] })),
    gaps: [...new Set(gaps)],
  };
}
